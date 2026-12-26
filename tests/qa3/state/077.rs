// try: moments written through every repo of the store come back the same to the microsecond, or are refused as an error
// crate: kage-store
// limit: 10m
//! Every repository that keeps a time is given the same moments: with
//! nanoseconds, around Postgres's epoch (2000) and Unix's (1970), in year 1,
//! before it, in 9999, `Timestamp::MAX` and `Timestamp::MIN`; in sessions of
//! three time zones. Then every column that is read back is set to values
//! `jiff` cannot hold. The numbers in front of the checks:
//!
//! 1. The same moment comes back whatever the session's time zone.
//! 2. Nanoseconds: the same to the microsecond.
//! 3. Before 2000, before 1970, year 1: the same to the microsecond.
//! 4. `Timestamp::MAX`: the same or refused, and no sum of dates panics.
//! 5. A date of 9999: the same.
//! 6. `Timestamp::MIN`: refused, as a row and as a bound of a query.
//! 7. `infinity` and other values `jiff` cannot hold: an error, no other
//!    moment.
//! 8. What was accepted on the way in can be read again.
//! 9. Times are ordered as moments, and paging by time neither skips nor
//!    repeats.
//! 10. One job that cannot be read does not fail the claim of the others
//!     (F466).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout,
    missing_docs
)]

mod common;

use std::any::Any;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Display;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::str::FromStr as _;
use std::task::Poll;
use std::time::Duration;

use common::TestDb;
use jiff::{Timestamp, civil};
use kage_core::alert::AlertSeverity;
use kage_core::config::ArtifactsConfig;
use kage_core::domain::{
    ArtifactKind, Attempt, AuditActor, AuditEvent, AuditOutcome, BandwidthUsage, BreakerState,
    CookieChange, DeliveryState, DomainBreaker, Engine, Exit, FetchRecord, FrontierEntry,
    FrontierSource, FrontierState, HealthEvent, HeldCookie, HttpCookie, Job, JobItem, JobItemState,
    JobKind, JobOrigin, JobState, OfferedCookie, Persona, PersonaDomainState, PersonaState,
    ProxyHealth, ProxyReplacement, ProxyState, Render, ReplaceReason, SelftestRun, Session,
    SessionId, SubjectKind, Timing, Visit, WebhookAttempt, WebhookDelivery, WebhookEvent, hour_of,
};
use kage_core::duration::HumanDuration;
use kage_core::ids::{
    ApiKeyId, AttemptId, AuditEventId, FrontierId, HealthEventId, JobId, JobItemId, RequestId,
    ResultId, SelftestRunId, WebhookDeliveryId,
};
use kage_core::outcome::Outcome;
use kage_store::repo::{AttemptEnd, HttpAsset, JobCursor, ResponseCacheEntry};
use kage_store::{ArtifactStore, NewArtifact, Store};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use uuid::Uuid;

const RETENTION_DAYS: u32 = 14;
const ZONES: [&str; 3] = ["UTC", "America/New_York", "Pacific/Kiritimati"];
const BAD_MOMENTS: [&str; 4] = [
    "infinity",
    "-infinity",
    "9999-12-31 00:00:00+00",
    "12000-01-01 00:00:00+00",
];
const BAD_DATES: [&str; 3] = ["infinity", "-infinity", "12000-01-01"];

const PROBES: [&str; 23] = [
    "api_keys",
    "sessions",
    "audit",
    "artifacts",
    "http_assets",
    "response_cache",
    "cookies",
    "health_events",
    "selftest_runs",
    "breakers",
    "requests",
    "attempts",
    "results",
    "list_read",
    "jobs",
    "job_items",
    "frontier",
    "personas",
    "domain_state",
    "proxies",
    "webhooks",
    "site_choices",
    "bandwidth",
];

/// The columns of a probe that its reads go through.
fn columns(probe: &str) -> &'static [(&'static str, &'static str)] {
    match probe {
        "api_keys" => &[
            ("api_keys", "created_at"),
            ("api_keys", "disabled_at"),
            ("api_keys", "last_used_at"),
        ],
        "sessions" => &[
            ("sessions", "created_at"),
            ("sessions", "last_used_at"),
            ("sessions", "expires_at"),
        ],
        "audit" => &[("audit_events", "at")],
        "artifacts" => &[("artifacts", "created_at"), ("artifacts", "expires_at")],
        "http_assets" => &[("http_assets", "fresh_until"), ("http_assets", "stored_at")],
        "response_cache" => &[
            ("response_cache", "cached_at"),
            ("response_cache", "expires_at"),
        ],
        "cookies" => &[
            ("http_cookies", "expires_at"),
            ("http_cookies", "created_at"),
            ("http_cookies", "last_used_at"),
            ("http_cookie_changes", "held_expires_at"),
            ("http_cookie_changes", "offered_expires_at"),
        ],
        "health_events" => &[("health_events", "at")],
        "selftest_runs" => &[
            ("selftest_runs", "started_at"),
            ("selftest_runs", "finished_at"),
        ],
        "breakers" => &[
            ("domain_breakers", "window_started_at"),
            ("domain_breakers", "paused_until"),
            ("domain_breakers", "trial_started_at"),
            ("domain_breakers", "updated_at"),
        ],
        "requests" => &[
            ("requests", "created_at"),
            ("requests", "finished_at"),
            ("requests", "acted_at"),
        ],
        "attempts" => &[("attempts", "started_at"), ("attempts", "finished_at")],
        "results" => &[("results", "created_at"), ("results", "cached_at")],
        "list_read" => &[
            ("attempts", "started_at"),
            ("results", "created_at"),
            ("results", "cached_at"),
        ],
        "jobs" => &[
            ("jobs", "created_at"),
            ("jobs", "started_at"),
            ("jobs", "finished_at"),
            ("jobs", "deadline"),
            ("jobs", "paused_until"),
            ("jobs", "idempotency_until"),
        ],
        "job_items" => &[
            ("job_items", "not_before"),
            ("job_items", "created_at"),
            ("job_items", "started_at"),
            ("job_items", "finished_at"),
        ],
        "frontier" => &[
            ("crawl_frontier", "lastmod"),
            ("crawl_frontier", "created_at"),
            ("crawl_frontier", "fetched_at"),
        ],
        "personas" => &[
            ("personas", "created_at"),
            ("personas", "warmed_at"),
            ("personas", "retired_at"),
            ("personas", "profile_archived_at"),
            ("personas", "profile_deleted_at"),
        ],
        "domain_state" => &[
            ("persona_domain_state", "cooldown_until"),
            ("persona_domain_state", "last_request_at"),
            ("persona_domain_state", "block_window_started_at"),
        ],
        "proxies" => &[
            ("proxies", "created_at"),
            ("proxies", "retired_at"),
            ("proxies", "backoff_until"),
            ("proxies", "failing_since"),
            ("proxies", "replacement_requested_at"),
        ],
        "webhooks" => &[
            ("webhook_deliveries", "next_attempt_at"),
            ("webhook_deliveries", "created_at"),
            ("webhook_deliveries", "finished_at"),
            ("webhook_attempts", "started_at"),
        ],
        // Written only: no repository reads these columns back.
        _ => &[],
    }
}

struct World {
    store: Store,
    artifacts: ArtifactStore,
}

/// A column set to a value of its own type before the reads.
#[derive(Clone, Copy)]
struct Bad {
    table: &'static str,
    column: &'static str,
    value: &'static str,
    kind: &'static str,
}

/// Each field: its name, what was to be kept, what came back.
type Fields = Vec<(&'static str, Timestamp, Option<Timestamp>)>;

enum Seen {
    Refused(String),
    Unreadable(String),
    Panicked(String),
    Absent,
    Back(Fields),
}

macro_rules! wrote {
    ($call:expr) => {
        match $call {
            Ok(value) => value,
            Err(error) => return Seen::Refused(short(&error)),
        }
    };
}

macro_rules! got {
    ($call:expr) => {
        match $call {
            Ok(value) => value,
            Err(error) => return Seen::Unreadable(short(&error)),
        }
    };
}

macro_rules! row {
    ($call:expr) => {
        match $call {
            Ok(Some(value)) => value,
            Ok(None) => return Seen::Absent,
            Err(error) => return Seen::Unreadable(short(&error)),
        }
    };
}

fn short(error: &dyn Display) -> String {
    error.to_string().chars().take(160).collect()
}

fn said(payload: &(dyn Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|text| (*text).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a panic without words".to_owned())
}

/// What the probe saw, a panic of it included.
async fn guard(probe: impl Future<Output = Seen>) -> Seen {
    let mut probe = std::pin::pin!(probe);
    std::future::poll_fn(|context| {
        match catch_unwind(AssertUnwindSafe(|| probe.as_mut().poll(context))) {
            Ok(polled) => polled,
            Err(payload) => Poll::Ready(Seen::Panicked(said(payload.as_ref()))),
        }
    })
    .await
}

async fn spoil(store: &Store, bad: Option<Bad>) -> Result<(), sqlx::Error> {
    if let Some(Bad {
        table,
        column,
        value,
        kind,
    }) = bad
    {
        let sql =
            format!("UPDATE {table} SET {column} = $1::text::{kind} WHERE {column} IS NOT NULL");
        let done = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(value)
            .execute(store.pool())
            .await?;
        assert!(done.rows_affected() > 0, "no row of {table} to spoil");
    }
    Ok(())
}

async fn mend(store: &Store, bad: Bad) {
    let Bad {
        table,
        column,
        value,
        kind,
    } = bad;
    let sql = format!(
        "UPDATE {table} SET {column} = '2026-01-01 00:00:00+00'::{kind} \
         WHERE {column} = $1::text::{kind}"
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(value)
        .execute(store.pool())
        .await
        .unwrap();
}

async fn moment_of(store: &Store, sql: &'static str, key: &str) -> Result<Timestamp, sqlx::Error> {
    sqlx::query_scalar::<_, jiff_sqlx::Timestamp>(sql)
        .bind(key)
        .fetch_one(store.pool())
        .await
        .map(jiff_sqlx::Timestamp::to_jiff)
}

fn job(key: ApiKeyId) -> Job {
    Job {
        id: JobId::new(),
        api_key_id: key,
        kind: JobKind::Batch,
        state: JobState::Queued,
        spec: serde_json::json!({}),
        idempotency_key: None,
        idempotency_hash: None,
        idempotency_until: None,
        origin: JobOrigin::Api,
        webhook_url: None,
        webhook_secret: None,
        items_total: 1,
        items_succeeded: 0,
        items_failed: 0,
        items_cancelled: 0,
        lost_leases: 0,
        cancel_requested: false,
        error: None,
        deadline: None,
        paused_until: None,
        paused_reason: None,
        created_at: common::now(),
        started_at: None,
        finished_at: None,
    }
}

fn item(job: JobId, request: Option<RequestId>) -> JobItem {
    JobItem {
        id: JobItemId::new(),
        job_id: job,
        seq: 0,
        state: JobItemState::Queued,
        input: serde_json::json!({}),
        site: None,
        request_id: request,
        outcome: None,
        output: None,
        error: None,
        not_before: None,
        claims: 0,
        created_at: common::now(),
        started_at: None,
        finished_at: None,
    }
}

fn attempt(request: RequestId, at: Timestamp) -> Attempt {
    Attempt {
        id: AttemptId::new(),
        request_id: request,
        n: 1,
        persona_id: None,
        engine: None,
        exit: Some(Exit::Pool),
        render: Render::Http,
        started_at: at,
        finished_at: at,
        status: Some(200),
        final_url: None,
        redirects: Vec::new(),
        truncated: false,
        outcome: Outcome::Ok,
        block: None,
        timing: Timing::default(),
        seed: None,
        reason: None,
        patience_ms: None,
        is_final: true,
    }
}

fn record(request: RequestId, created_at: Timestamp, cached_at: Option<Timestamp>) -> FetchRecord {
    FetchRecord {
        id: ResultId::new(),
        request_id: request,
        outcome: Outcome::Ok,
        status: Some(200),
        headers: Vec::new(),
        final_url: None,
        redirects: Vec::new(),
        truncated: false,
        extract: None,
        reading: None,
        xhr: None,
        artifacts: Vec::new(),
        persona: None,
        block: None,
        cached: cached_at.is_some(),
        cached_at,
        reason: None,
        visit: Visit::default(),
        created_at,
    }
}

fn delivery(job: JobId, state: DeliveryState, at: Timestamp) -> WebhookDelivery {
    let pending = state == DeliveryState::Pending;
    WebhookDelivery {
        id: WebhookDeliveryId::new(),
        job_id: job,
        event: WebhookEvent::JobCompleted,
        origin: "https://hooks.test:443".to_owned(),
        body: "{}".to_owned(),
        state,
        attempts: 0,
        next_attempt_at: pending.then_some(at),
        created_at: at,
        finished_at: (!pending).then_some(at),
    }
}

/// A persona with its own proxy, both of today.
async fn persona(store: &Store) -> Persona {
    common::seed_persona(store).await
}

async fn api_keys(world: &World, at: Timestamp, bad: Option<Bad>) -> Seen {
    let store = &world.store;
    let mut key = common::api_key("moment", &[]);
    key.created_at = at;
    key.disabled_at = Some(at);
    key.last_used_at = Some(at);
    wrote!(store.api_keys().insert(&key).await);
    wrote!(spoil(store, bad).await);
    let back = row!(store.api_keys().get(key.id).await);
    Seen::Back(vec![
        ("api_keys.created_at", at, Some(back.created_at)),
        ("api_keys.disabled_at", at, back.disabled_at),
        ("api_keys.last_used_at", at, back.last_used_at),
    ])
}

async fn sessions(world: &World, at: Timestamp, bad: Option<Bad>) -> Seen {
    let store = &world.store;
    let key = common::seed_key(store).await;
    let persona = persona(store).await;
    let session = Session {
        id: SessionId::mint(),
        api_key_id: key.id,
        persona_id: persona.id,
        created_at: at,
        last_used_at: at,
        expires_at: at,
        domain: None,
    };
    wrote!(store.sessions().insert(&session, 10).await);
    wrote!(spoil(store, bad).await);
    let back = row!(store.sessions().get(key.id, &session.id).await);
    Seen::Back(vec![
        ("sessions.created_at", at, Some(back.created_at)),
        ("sessions.last_used_at", at, Some(back.last_used_at)),
        ("sessions.expires_at", at, Some(back.expires_at)),
    ])
}

async fn audit(world: &World, at: Timestamp, bad: Option<Bad>) -> Seen {
    let store = &world.store;
    let event = AuditEvent {
        id: AuditEventId::new(),
        at,
        actor: AuditActor::System,
        action: "try.moment".to_owned(),
        target: None,
        outcome: AuditOutcome::Success,
        details: serde_json::json!({}),
    };
    wrote!(store.audit_events().insert(&event).await);
    wrote!(spoil(store, bad).await);
    let back = got!(store.audit_events().list(None, 100).await);
    let back = back.iter().find(|found| found.id == event.id);
    Seen::Back(vec![("audit_events.at", at, back.map(|found| found.at))])
}

async fn artifacts(world: &World, at: Timestamp, bad: Option<Bad>) -> Seen {
    let new = NewArtifact {
        kind: ArtifactKind::RawBody,
        content_type: "text/plain",
        request_id: None,
        bytes: b"moment",
    };
    let artifact = wrote!(world.artifacts.put(new, at).await);
    wrote!(spoil(&world.store, bad).await);
    let back = row!(world.artifacts.get(artifact.id).await);
    let kept = Duration::from_secs(u64::from(RETENTION_DAYS) * 86_400);
    Seen::Back(vec![
        ("artifacts.created_at", at, Some(back.created_at)),
        (
            "artifacts.expires_at",
            kage_core::duration::after(at, kept),
            Some(back.expires_at),
        ),
    ])
}

async fn http_assets(world: &World, at: Timestamp, bad: Option<Bad>) -> Seen {
    let store = &world.store;
    let persona = persona(store).await;
    let asset = HttpAsset {
        url: "https://example.org/a.css".to_owned(),
        host: "example.org".to_owned(),
        etag: Some("\"1\"".to_owned()),
        last_modified: None,
        fresh_until: Some(at),
        policy: String::new(),
        varied_by: None,
        stored_at: at,
    };
    wrote!(
        store
            .http_assets()
            .save(persona.id, persona.proxy_id, &[asset], &[])
            .await
    );
    wrote!(spoil(store, bad).await);
    let back = got!(
        store
            .http_assets()
            .list(persona.id, persona.proxy_id)
            .await
    );
    let Some(back) = back.first() else {
        return Seen::Absent;
    };
    Seen::Back(vec![
        ("http_assets.fresh_until", at, back.fresh_until),
        ("http_assets.stored_at", at, Some(back.stored_at)),
    ])
}

async fn response_cache(world: &World, at: Timestamp, bad: Option<Bad>) -> Seen {
    let store = &world.store;
    let request = common::request(None);
    wrote!(store.requests().insert(&request).await);
    let result = record(request.id, common::now(), None);
    wrote!(store.results().insert(&result).await);
    let entry = ResponseCacheEntry {
        cache_key: Uuid::now_v7().to_string(),
        url_key: request.url.clone(),
        result_id: result.id,
        api_key_id: None,
        cached_at: at,
        expires_at: at,
    };
    wrote!(store.response_cache().put(&entry).await);
    wrote!(spoil(store, bad).await);
    // Older than every moment that is put, so that the entry has not expired.
    let early: Timestamp = "-000200-01-01T00:00:00Z".parse().unwrap();
    let back = row!(store.response_cache().get(&entry.cache_key, early).await);
    Seen::Back(vec![
        ("response_cache.cached_at", at, Some(back.cached_at)),
        ("response_cache.expires_at", at, Some(back.expires_at)),
    ])
}

async fn cookies(world: &World, at: Timestamp, bad: Option<Bad>) -> Seen {
    let store = &world.store;
    let persona = persona(store).await;
    let cookie = HttpCookie {
        domain: "example.org".to_owned(),
        host_only: true,
        path: "/".to_owned(),
        name: "a".to_owned(),
        value: "1".to_owned(),
        secure: false,
        http_only: false,
        same_site: None,
        expires_at: Some(at),
        created_at: at,
        last_used_at: at,
    };
    let held = HeldCookie {
        value: "0".to_owned(),
        expires_at: Some(at),
    };
    let change = CookieChange {
        domain: cookie.domain.clone(),
        host_only: true,
        path: "/".to_owned(),
        name: "a".to_owned(),
        secure: false,
        held: Some(held.clone()),
        offered: Some(OfferedCookie::Cookie {
            state: held,
            secure: false,
        }),
        moved: false,
    };
    wrote!(
        store
            .http_cookies()
            .replace_with_changes(persona.proxy_id, Some(persona.id), &[cookie], &[change])
            .await
    );
    wrote!(spoil(store, bad).await);
    let jar = got!(
        store
            .http_cookies()
            .list(persona.proxy_id, Some(persona.id))
            .await
    );
    let changes = got!(
        store
            .http_cookies()
            .changes(persona.proxy_id, Some(persona.id))
            .await
    );
    let (Some(cookie), Some(change)) = (jar.first(), changes.first()) else {
        return Seen::Absent;
    };
    let offered = match &change.offered {
        Some(OfferedCookie::Cookie { state, .. }) => state.expires_at,
        _ => None,
    };
    Seen::Back(vec![
        ("http_cookies.expires_at", at, cookie.expires_at),
        ("http_cookies.created_at", at, Some(cookie.created_at)),
        ("http_cookies.last_used_at", at, Some(cookie.last_used_at)),
        (
            "http_cookie_changes.held_expires_at",
            at,
            change.held.as_ref().and_then(|held| held.expires_at),
        ),
        ("http_cookie_changes.offered_expires_at", at, offered),
    ])
}

async fn health_events(world: &World, at: Timestamp, bad: Option<Bad>) -> Seen {
    let store = &world.store;
    let event = HealthEvent {
        id: HealthEventId::new(),
        at,
        subject_kind: SubjectKind::System,
        subject_id: None,
        kind: "try_moment".to_owned(),
        severity: AlertSeverity::Info,
        details: serde_json::json!({}),
    };
    wrote!(store.health_events().insert(&event).await);
    wrote!(spoil(store, bad).await);
    let back = got!(store.health_events().recent(None, 100).await);
    let back = back.iter().find(|found| found.id == event.id);
    Seen::Back(vec![("health_events.at", at, back.map(|found| found.at))])
}

async fn selftest_runs(world: &World, at: Timestamp, bad: Option<Bad>) -> Seen {
    let store = &world.store;
    let persona = persona(store).await;
    let run = SelftestRun {
        id: SelftestRunId::new(),
        persona_id: persona.id,
        engine: Engine::Chromium,
        render: Render::Browser,
        started_at: at,
        finished_at: at,
        passed: true,
        score: None,
        findings: serde_json::json!({}),
    };
    wrote!(store.selftest_runs().insert(&run).await);
    wrote!(spoil(store, bad).await);
    let back = row!(
        store
            .selftest_runs()
            .latest(persona.id, Render::Browser)
            .await
    );
    Seen::Back(vec![
        ("selftest_runs.started_at", at, Some(back.started_at)),
        ("selftest_runs.finished_at", at, Some(back.finished_at)),
    ])
}

async fn breakers(world: &World, at: Timestamp, bad: Option<Bad>) -> Seen {
    let store = &world.store;
    let breaker = DomainBreaker {
        domain: format!("{}.test", Uuid::now_v7().simple()),
        state: BreakerState::Closed,
        block_count_1h: 0,
        window_started_at: Some(at),
        paused_until: Some(at),
        trips: 0,
        trial_started_at: Some(at),
        updated_at: at,
    };
    wrote!(store.domain_breakers().upsert(&breaker).await);
    wrote!(spoil(store, bad).await);
    let back = row!(store.domain_breakers().get(&breaker.domain).await);
    Seen::Back(vec![
        (
            "domain_breakers.window_started_at",
            at,
            back.window_started_at,
        ),
        ("domain_breakers.paused_until", at, back.paused_until),
        (
            "domain_breakers.trial_started_at",
            at,
            back.trial_started_at,
        ),
        ("domain_breakers.updated_at", at, Some(back.updated_at)),
    ])
}

async fn requests(world: &World, at: Timestamp, bad: Option<Bad>) -> Seen {
    let store = &world.store;
    let mut ended = common::request(None);
    ended.created_at = at;
    ended.finished_at = Some(at);
    wrote!(store.requests().insert(&ended).await);
    let open = common::request(None);
    wrote!(store.requests().insert(&open).await);
    let marked = wrote!(store.requests().mark_acted(open.id, None, at).await);
    assert!(marked, "the open request was not marked");
    wrote!(spoil(store, bad).await);
    let back = row!(store.requests().get(ended.id).await);
    let acted = got!(store.requests().acted_at(open.id).await);
    Seen::Back(vec![
        ("requests.created_at", at, Some(back.created_at)),
        ("requests.finished_at", at, back.finished_at),
        ("requests.acted_at", at, acted),
    ])
}

async fn attempts(world: &World, at: Timestamp, bad: Option<Bad>) -> Seen {
    let store = &world.store;
    let request = common::request(None);
    wrote!(store.requests().insert(&request).await);
    wrote!(store.attempts().insert(&attempt(request.id, at)).await);
    wrote!(spoil(store, bad).await);
    let back = got!(store.attempts().list_for_request(request.id).await);
    let Some(back) = back.first() else {
        return Seen::Absent;
    };
    Seen::Back(vec![
        ("attempts.started_at", at, Some(back.started_at)),
        ("attempts.finished_at", at, Some(back.finished_at)),
    ])
}

async fn results(world: &World, at: Timestamp, bad: Option<Bad>) -> Seen {
    let store = &world.store;
    let request = common::request(None);
    wrote!(store.requests().insert(&request).await);
    let result = record(request.id, at, Some(at));
    wrote!(store.results().insert(&result).await);
    wrote!(spoil(store, bad).await);
    let back = row!(store.results().get(result.id).await);
    let ended = row!(store.requests().get(request.id).await);
    Seen::Back(vec![
        ("results.created_at", at, Some(back.created_at)),
        ("results.cached_at", at, back.cached_at),
        ("requests.finished_at (by the result)", at, ended.finished_at),
    ])
}

/// The same rows read as `GET /v1/jobs/{id}/results` reads them, as JSON.
async fn list_read(world: &World, at: Timestamp, bad: Option<Bad>) -> Seen {
    let store = &world.store;
    let key = common::seed_key(store).await;
    let job = job(key.id);
    wrote!(store.jobs().insert(&job).await);
    let mut request = common::request(Some(key.id));
    request.job_id = Some(job.id);
    wrote!(store.requests().insert(&request).await);
    wrote!(store.attempts().insert(&attempt(request.id, at)).await);
    wrote!(
        store
            .results()
            .insert(&record(request.id, at, Some(at)))
            .await
    );
    wrote!(
        store
            .job_items()
            .insert(&item(job.id, Some(request.id)))
            .await
    );
    wrote!(spoil(store, bad).await);
    let read = got!(store.job_items().list_read(job.id, None, 10).await);
    let Some(read) = read.first() else {
        return Seen::Absent;
    };
    let (Some(attempt), Some(result)) = (read.attempts.first(), read.result.as_ref()) else {
        return Seen::Absent;
    };
    Seen::Back(vec![
        ("list_read attempts.started_at", at, Some(attempt.started_at)),
        (
            "list_read attempts.finished_at",
            at,
            Some(attempt.finished_at),
        ),
        ("list_read results.created_at", at, Some(result.created_at)),
        ("list_read results.cached_at", at, result.cached_at),
    ])
}

async fn jobs(world: &World, at: Timestamp, bad: Option<Bad>) -> Seen {
    let store = &world.store;
    let key = common::seed_key(store).await;
    let mut job = job(key.id);
    job.created_at = at;
    job.idempotency_until = Some(at);
    job.deadline = Some(at);
    job.paused_until = Some(at);
    job.started_at = Some(at);
    job.finished_at = Some(at);
    wrote!(store.jobs().insert(&job).await);
    wrote!(spoil(store, bad).await);
    let back = row!(store.jobs().get(job.id).await);
    let listed = got!(store.jobs().list_of_key(key.id, None, 10).await);
    Seen::Back(vec![
        ("jobs.created_at", at, Some(back.created_at)),
        ("jobs.idempotency_until", at, back.idempotency_until),
        ("jobs.deadline", at, back.deadline),
        ("jobs.paused_until", at, back.paused_until),
        ("jobs.started_at", at, back.started_at),
        ("jobs.finished_at", at, back.finished_at),
        (
            "jobs.created_at (listed)",
            at,
            listed.first().map(|found| found.created_at),
        ),
    ])
}

async fn job_items(world: &World, at: Timestamp, bad: Option<Bad>) -> Seen {
    let store = &world.store;
    let key = common::seed_key(store).await;
    let job = job(key.id);
    wrote!(store.jobs().insert(&job).await);
    let mut new = item(job.id, None);
    new.not_before = Some(at);
    new.created_at = at;
    new.started_at = Some(at);
    new.finished_at = Some(at);
    wrote!(store.job_items().insert(&new).await);
    wrote!(spoil(store, bad).await);
    let back = got!(store.job_items().list(job.id, None, 10).await);
    let Some(back) = back.first() else {
        return Seen::Absent;
    };
    Seen::Back(vec![
        ("job_items.not_before", at, back.not_before),
        ("job_items.created_at", at, Some(back.created_at)),
        ("job_items.started_at", at, back.started_at),
        ("job_items.finished_at", at, back.finished_at),
    ])
}

async fn frontier(world: &World, at: Timestamp, bad: Option<Bad>) -> Seen {
    let store = &world.store;
    let key = common::seed_key(store).await;
    let mut job = job(key.id);
    job.kind = JobKind::Crawl;
    wrote!(store.jobs().insert(&job).await);
    let lease = common::hold(store, job.id, common::now()).await;
    let entry = FrontierEntry {
        id: FrontierId::new(),
        job_id: job.id,
        seq: 0,
        url: "https://example.org/".to_owned(),
        url_key: "https://example.org/".to_owned(),
        site: "example.org".to_owned(),
        depth: 0,
        state: FrontierState::Queued,
        skip_reason: None,
        source: FrontierSource::Seed,
        found_on: None,
        discovered_from: None,
        furniture: false,
        links: Vec::new(),
        text_links: 0,
        spellings: Vec::new(),
        final_url: None,
        left_site: false,
        content_hash: None,
        simhash: None,
        duplicate_of: None,
        near_duplicate_of: None,
        lastmod: Some(at),
        item_id: None,
        created_at: at,
        fetched_at: Some(at),
    };
    wrote!(store.crawl_frontier().save(lease, &[entry]).await);
    wrote!(spoil(store, bad).await);
    let back = got!(store.crawl_frontier().all(job.id).await);
    let Some(back) = back.first() else {
        return Seen::Absent;
    };
    Seen::Back(vec![
        ("crawl_frontier.lastmod", at, back.lastmod),
        ("crawl_frontier.created_at", at, Some(back.created_at)),
        ("crawl_frontier.fetched_at", at, back.fetched_at),
    ])
}

async fn personas(world: &World, at: Timestamp, bad: Option<Bad>) -> Seen {
    let store = &world.store;
    let proxy = common::proxy(&format!("ref-{}", Uuid::now_v7()));
    wrote!(store.proxies().insert(&proxy).await);
    let mut persona = common::persona(proxy.id);
    persona.state = PersonaState::Retired;
    persona.retire_reason = Some("try".to_owned());
    persona.created_at = at;
    persona.warmed_at = Some(at);
    persona.retired_at = Some(at);
    persona.profile_archived_at = Some(at);
    persona.profile_archive = Some("try".to_owned());
    persona.profile_deleted_at = Some(at);
    wrote!(store.personas().insert(&persona).await);
    wrote!(spoil(store, bad).await);
    let back = row!(store.personas().get(persona.id).await);
    Seen::Back(vec![
        ("personas.created_at", at, Some(back.created_at)),
        ("personas.warmed_at", at, back.warmed_at),
        ("personas.retired_at", at, back.retired_at),
        (
            "personas.profile_archived_at",
            at,
            back.profile_archived_at,
        ),
        ("personas.profile_deleted_at", at, back.profile_deleted_at),
    ])
}

async fn domain_state(world: &World, at: Timestamp, bad: Option<Bad>) -> Seen {
    let store = &world.store;
    let persona = persona(store).await;
    let mut state = PersonaDomainState::new(persona.id, "example.org");
    state.cooldown_until = Some(at);
    state.last_request_at = Some(at);
    state.block_window_started_at = Some(at);
    wrote!(store.persona_domain_state().upsert(&state).await);
    wrote!(spoil(store, bad).await);
    let back = row!(
        store
            .persona_domain_state()
            .get(persona.id, "example.org")
            .await
    );
    Seen::Back(vec![
        (
            "persona_domain_state.cooldown_until",
            at,
            back.cooldown_until,
        ),
        (
            "persona_domain_state.last_request_at",
            at,
            back.last_request_at,
        ),
        (
            "persona_domain_state.block_window_started_at",
            at,
            back.block_window_started_at,
        ),
    ])
}

async fn proxies(world: &World, at: Timestamp, bad: Option<Bad>) -> Seen {
    let store = &world.store;
    let mut proxy = common::proxy(&format!("ref-{}", Uuid::now_v7()));
    proxy.state = ProxyState::Retired;
    proxy.created_at = at;
    proxy.retired_at = Some(at);
    proxy.backoff_until = Some(at);
    proxy.failing_since = Some(at);
    proxy.replacement = Some(ProxyReplacement {
        requested_at: at,
        reason: ReplaceReason::Operator,
        ticket: None,
    });
    let mut health = ProxyHealth::new(at, true);
    health.reputation_checked_at = Some(at);
    proxy.last_health = Some(health);
    wrote!(store.proxies().insert(&proxy).await);
    wrote!(spoil(store, bad).await);
    let back = row!(store.proxies().get(proxy.id).await);
    Seen::Back(vec![
        ("proxies.created_at", at, Some(back.created_at)),
        ("proxies.retired_at", at, back.retired_at),
        ("proxies.backoff_until", at, back.backoff_until),
        ("proxies.failing_since", at, back.failing_since),
        (
            "proxies.replacement_requested_at",
            at,
            back.replacement.map(|replacement| replacement.requested_at),
        ),
        (
            "proxies.last_health.checked_at (JSON)",
            at,
            back.last_health.as_ref().map(|health| health.checked_at),
        ),
        (
            "proxies.last_health.reputation_checked_at (JSON)",
            at,
            back.last_health
                .and_then(|health| health.reputation_checked_at),
        ),
    ])
}

async fn webhooks(world: &World, at: Timestamp, bad: Option<Bad>) -> Seen {
    let store = &world.store;
    let key = common::seed_key(store).await;
    let job = job(key.id);
    wrote!(store.jobs().insert(&job).await);
    let retried = delivery(job.id, DeliveryState::Pending, at);
    wrote!(store.webhooks().enqueue(&retried).await);
    // Took no time: the sum of a date has its own check.
    let tried = WebhookAttempt {
        delivery_id: retried.id,
        n: 1,
        started_at: at,
        duration_ms: 0,
        status: Some(500),
        error: None,
    };
    wrote!(
        store
            .webhooks()
            .record(&tried, AttemptEnd::Retry(at))
            .await
    );
    let done = delivery(job.id, DeliveryState::Delivered, at);
    wrote!(store.webhooks().enqueue(&done).await);
    wrote!(spoil(store, bad).await);
    let retried = row!(store.webhooks().get(retried.id).await);
    let done = row!(store.webhooks().get(done.id).await);
    let log = got!(store.webhooks().attempts(retried.id).await);
    Seen::Back(vec![
        (
            "webhook_deliveries.next_attempt_at",
            at,
            retried.next_attempt_at,
        ),
        (
            "webhook_deliveries.created_at",
            at,
            Some(retried.created_at),
        ),
        ("webhook_deliveries.finished_at", at, done.finished_at),
        (
            "webhook_attempts.started_at",
            at,
            log.first().map(|found| found.started_at),
        ),
    ])
}

/// The choices of a site's scout and plain exit: written by their repos,
/// read here by hand.
async fn site_choices(world: &World, at: Timestamp, bad: Option<Bad>) -> Seen {
    let store = &world.store;
    let persona = persona(store).await;
    let mut exit = common::proxy(&format!("ref-{}", Uuid::now_v7()));
    exit.country = None;
    wrote!(store.proxies().insert(&exit).await);
    let site = format!("{}.test", Uuid::now_v7().simple());
    wrote!(store.site_scouts().set(&site, persona.id, at).await);
    wrote!(store.site_exits().set(&site, exit.id, at).await);
    wrote!(spoil(store, bad).await);
    let since = got!(
        moment_of(
            store,
            "SELECT since FROM site_scouts WHERE site = $1",
            &site
        )
        .await
    );
    let chosen = got!(
        moment_of(
            store,
            "SELECT chosen_at FROM site_exits WHERE site = $1",
            &site
        )
        .await
    );
    let met = got!(
        moment_of(
            store,
            "SELECT since FROM plain_exit_sites WHERE site = $1",
            &site
        )
        .await
    );
    Seen::Back(vec![
        ("site_scouts.since", at, Some(since)),
        ("site_exits.chosen_at", at, Some(chosen)),
        ("plain_exit_sites.since", at, Some(met)),
    ])
}

async fn bandwidth(world: &World, at: Timestamp, bad: Option<Bad>) -> Seen {
    let store = &world.store;
    let usage = BandwidthUsage {
        hour: hour_of(at),
        persona_id: None,
        egress: Exit::Pool,
        domain: format!("{}.test", Uuid::now_v7().simple()),
        bytes_up: 1,
        bytes_down: 1,
    };
    wrote!(store.bandwidth().add(std::slice::from_ref(&usage)).await);
    wrote!(spoil(store, bad).await);
    let hour = got!(
        moment_of(
            store,
            "SELECT hour FROM bandwidth_usage WHERE domain = $1",
            &usage.domain
        )
        .await
    );
    Seen::Back(vec![("bandwidth_usage.hour", usage.hour, Some(hour))])
}

async fn probe(world: &World, name: &str, at: Timestamp, bad: Option<Bad>) -> Seen {
    match name {
        "api_keys" => Box::pin(api_keys(world, at, bad)).await,
        "sessions" => Box::pin(sessions(world, at, bad)).await,
        "audit" => Box::pin(audit(world, at, bad)).await,
        "artifacts" => Box::pin(artifacts(world, at, bad)).await,
        "http_assets" => Box::pin(http_assets(world, at, bad)).await,
        "response_cache" => Box::pin(response_cache(world, at, bad)).await,
        "cookies" => Box::pin(cookies(world, at, bad)).await,
        "health_events" => Box::pin(health_events(world, at, bad)).await,
        "selftest_runs" => Box::pin(selftest_runs(world, at, bad)).await,
        "breakers" => Box::pin(breakers(world, at, bad)).await,
        "requests" => Box::pin(requests(world, at, bad)).await,
        "attempts" => Box::pin(attempts(world, at, bad)).await,
        "results" => Box::pin(results(world, at, bad)).await,
        "list_read" => Box::pin(list_read(world, at, bad)).await,
        "jobs" => Box::pin(jobs(world, at, bad)).await,
        "job_items" => Box::pin(job_items(world, at, bad)).await,
        "frontier" => Box::pin(frontier(world, at, bad)).await,
        "personas" => Box::pin(personas(world, at, bad)).await,
        "domain_state" => Box::pin(domain_state(world, at, bad)).await,
        "proxies" => Box::pin(proxies(world, at, bad)).await,
        "webhooks" => Box::pin(webhooks(world, at, bad)).await,
        "site_choices" => Box::pin(site_choices(world, at, bad)).await,
        "bandwidth" => Box::pin(bandwidth(world, at, bad)).await,
        _ => panic!("no probe {name}"),
    }
}

/// Every method that takes a moment as a bound or a mark, over no row in
/// particular.
const ASKS: [&str; 22] = [
    "api_keys.set_disabled",
    "api_keys.touch",
    "sessions.of_key",
    "sessions.personas_for_site",
    "sessions.delete_expired",
    "audit_events.delete_before",
    "bandwidth.total_since",
    "bandwidth.by_persona_since",
    "bandwidth.by_domain_since",
    "response_cache.get",
    "response_cache.delete_expired",
    "site_scouts.readers",
    "health_events.exists_since",
    "proxies.replacements_since",
    "domain_breakers.modify",
    "requests.count_for_key_since",
    "webhooks.claim_due",
    "jobs.claim",
    "artifacts.sweep",
    "requests.mark_acted",
    "jobs.delete_finished",
    "requests.delete_before",
];

async fn ask(world: &World, name: &str, at: Timestamp) -> Seen {
    let store = &world.store;
    let key = ApiKeyId::new();
    match name {
        "api_keys.set_disabled" => {
            got!(store.api_keys().set_disabled(key, Some(at)).await);
        }
        "api_keys.touch" => got!(store.api_keys().touch(key, at).await),
        "sessions.of_key" => {
            got!(store.sessions().of_key(key, &SessionId::mint(), at).await);
        }
        "sessions.personas_for_site" => {
            got!(store.sessions().personas_for_site("example.org", at).await);
        }
        "sessions.delete_expired" => {
            got!(store.sessions().delete_expired(at).await);
        }
        "audit_events.delete_before" => {
            got!(store.audit_events().delete_before(at, 100).await);
        }
        "bandwidth.total_since" => {
            got!(store.bandwidth().total_since(at, Exit::Pool).await);
        }
        "bandwidth.by_persona_since" => {
            got!(store.bandwidth().by_persona_since(at).await);
        }
        "bandwidth.by_domain_since" => {
            got!(store.bandwidth().by_domain_since(at, 10).await);
        }
        "response_cache.get" => {
            got!(store.response_cache().get("none", at).await);
        }
        "response_cache.delete_expired" => {
            got!(store.response_cache().delete_expired(at).await);
        }
        "site_scouts.readers" => {
            got!(store.site_scouts().readers("example.org", at).await);
        }
        "health_events.exists_since" => {
            got!(store.health_events().exists_since("none", at).await);
        }
        "proxies.replacements_since" => {
            got!(store.proxies().replacements_since(at).await);
        }
        "domain_breakers.modify" => {
            got!(
                store
                    .domain_breakers()
                    .modify("asked.test", at, |_| ())
                    .await
            );
        }
        "requests.count_for_key_since" => {
            got!(store.requests().count_for_key_since(key, at).await);
        }
        "webhooks.claim_due" => {
            got!(store.webhooks().claim_due(at, at, &[]).await);
        }
        "jobs.claim" => {
            got!(store.jobs().claim(Uuid::now_v7(), at, at, 1, &[]).await);
        }
        "artifacts.sweep" => {
            got!(world.artifacts.sweep(at).await);
        }
        "requests.mark_acted" => {
            got!(store.requests().mark_acted(RequestId::new(), None, at).await);
        }
        "jobs.delete_finished" => {
            got!(store.jobs().delete_finished(at, None).await);
        }
        "requests.delete_before" => {
            got!(store.requests().delete_before(at, None, true).await);
        }
        _ => panic!("no question {name}"),
    }
    Seen::Back(Vec::new())
}

async fn world(db: &TestDb, zone: &str, dir: &tempfile::TempDir) -> World {
    let options = PgConnectOptions::from_str(&db.url)
        .unwrap()
        .options([("TimeZone", zone)]);
    let pool = PgPoolOptions::new()
        .max_connections(3)
        .connect_with(options)
        .await
        .unwrap();
    let said: String = sqlx::query_scalar("SELECT current_setting('TimeZone')")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(said, zone, "the session did not take the time zone");
    let store = Store::from_pool(pool);
    let config = ArtifactsConfig {
        dir: dir.path().join("artifacts"),
        retention_days: RETENTION_DAYS,
        gzip_min_bytes: 1024,
        sweep_interval: HumanDuration::from_hours(1),
    };
    let artifacts = ArtifactStore::new(store.clone(), &config);
    World { store, artifacts }
}

/// What did not hold: the sentence and the words, with where it was seen.
#[derive(Default)]
struct Found(BTreeMap<(u8, String), BTreeSet<String>>);

impl Found {
    fn fail(&mut self, sentence: u8, what: String, place: &str) {
        self.0
            .entry((sentence, what))
            .or_default()
            .insert(place.to_owned());
    }
}

struct Moment {
    label: &'static str,
    at: Timestamp,
    sentence: u8,
    may_be_refused: bool,
}

fn moments() -> Vec<Moment> {
    let of = |label, text: &str, sentence, may_be_refused| Moment {
        label,
        at: text.parse().unwrap(),
        sentence,
        may_be_refused,
    };
    vec![
        of(
            "nanoseconds",
            "2026-12-26T10:11:12.123456789Z",
            2,
            false,
        ),
        of(
            "last nanosecond of a day",
            "2026-12-26T23:59:59.999999999Z",
            2,
            false,
        ),
        of("Postgres's epoch", "2000-01-01T00:00:00Z", 3, false),
        of(
            "last nanosecond before 2000",
            "1999-12-31T23:59:59.999999999Z",
            3,
            false,
        ),
        of("1969", "1969-07-20T20:17:40.000001Z", 3, false),
        of(
            "last nanosecond before 1970",
            "1969-12-31T23:59:59.999999999Z",
            3,
            false,
        ),
        of("first moment of year 1", "0001-01-01T00:00:00Z", 3, false),
        of("in year 1", "0001-06-15T12:00:00.000000001Z", 3, false),
        of("101 BC", "-000100-06-15T12:00:00.000000001Z", 8, true),
        of("first day of 9999", "9999-01-01T00:00:00Z", 5, false),
        of(
            "last whole day of 9999",
            "9999-12-30T00:00:00.999999999Z",
            5,
            false,
        ),
        Moment {
            label: "Timestamp::MAX",
            at: Timestamp::MAX,
            sentence: 4,
            may_be_refused: true,
        },
        Moment {
            label: "Timestamp::MIN",
            at: Timestamp::MIN,
            sentence: 6,
            may_be_refused: true,
        },
    ]
}

fn same(got: Timestamp, kept: Timestamp) -> bool {
    got.duration_since(kept).as_nanos().abs() < 1_000
}

/// One moment through every repo, in one session's zone.
async fn keep(world: &World, moment: &Moment, zone: &str, found: &mut Found) {
    let mut held = 0;
    let mut came = BTreeSet::new();
    let mut refused = Vec::new();
    let mut refusals = BTreeSet::new();
    for name in PROBES {
        let place = format!("{zone}, {}", moment.label);
        match guard(probe(world, name, moment.at, None)).await {
            Seen::Back(fields) => {
                held += 1;
                for (field, kept, got) in fields {
                    let Some(got) = got else {
                        found.fail(moment.sentence, format!("{field}: nothing came back"), &place);
                        continue;
                    };
                    if kept == moment.at {
                        came.insert(got.to_string());
                    }
                    // What the store cannot hold has no "the same" either.
                    if !same(got, kept) {
                        found.fail(
                            moment.sentence,
                            format!("{field}: kept {kept}, came back {got}"),
                            &place,
                        );
                    }
                }
            }
            Seen::Refused(error) => {
                refused.push(name);
                refusals.insert(error.clone());
                if !moment.may_be_refused {
                    found.fail(moment.sentence, format!("{name}: refused: {error}"), &place);
                }
            }
            Seen::Unreadable(error) => {
                println!("unreadable {name} [{place}]: {error}");
                found.fail(
                    8,
                    format!("{name}: written and then not readable: {error}"),
                    &place,
                );
            }
            Seen::Absent => found.fail(8, format!("{name}: written, then not there"), &place),
            Seen::Panicked(what) => {
                found.fail(moment.sentence, format!("{name}: panic: {what}"), &place);
            }
        }
    }
    println!(
        "kept {} ({}) [{zone}]: read back from {held} of {} repos as {came:?}; refused by {}: \
         {refused:?} {refusals:?}",
        moment.label,
        moment.at,
        PROBES.len(),
        refused.len(),
    );
}

/// The day a persona's count is for: a `date` column.
async fn days(world: &World, found: &mut Found) {
    let days = [
        (civil::Date::MIN, 6, true),
        (civil::date(-100, 6, 15), 8, true),
        (civil::date(1, 1, 1), 3, false),
        (civil::date(1969, 12, 31), 3, false),
        (civil::date(1999, 12, 31), 3, false),
        (civil::date(2000, 1, 1), 3, false),
        (civil::Date::MAX, 4, false),
    ];
    for (day, sentence, may_be_refused) in days {
        let persona = persona(&world.store).await;
        let mut state = PersonaDomainState::new(persona.id, "example.org");
        state.counter_day = Some(day);
        let repo = world.store.persona_domain_state();
        match repo.upsert(&state).await {
            Err(error) => {
                println!("day {day}: refused: {}", short(&error));
                if !may_be_refused {
                    found.fail(sentence, format!("counter_day {day}: refused"), "days");
                }
            }
            Ok(()) => match repo.get(persona.id, "example.org").await {
                Ok(back) => {
                    let back = back.and_then(|back| back.counter_day);
                    println!("day {day}: came back {back:?}");
                    if back != Some(day) {
                        found.fail(
                            sentence,
                            format!("counter_day {day}: came back {back:?}"),
                            "days",
                        );
                    }
                }
                Err(error) => found.fail(
                    8,
                    format!("counter_day {day}: not readable: {}", short(&error)),
                    "days",
                ),
            },
        }
    }
    let persona = persona(&world.store).await;
    let mut state = PersonaDomainState::new(persona.id, "example.org");
    state.counter_day = Some(civil::date(2026, 1, 1));
    world
        .store
        .persona_domain_state()
        .upsert(&state)
        .await
        .unwrap();
    for value in BAD_DATES {
        let bad = Bad {
            table: "persona_domain_state",
            column: "counter_day",
            value,
            kind: "date",
        };
        spoil(&world.store, Some(bad)).await.unwrap();
        let read = guard(async {
            let back = row!(
                world
                    .store
                    .persona_domain_state()
                    .get(persona.id, "example.org")
                    .await
            );
            println!("day {value} read as {:?}", back.counter_day);
            Seen::Back(Vec::new())
        })
        .await;
        match read {
            Seen::Unreadable(error) => println!("day {value}: error: {error}"),
            Seen::Panicked(what) => found.fail(7, format!("counter_day {value}: {what}"), "days"),
            _ => found.fail(7, format!("counter_day {value}: read without error"), "days"),
        }
        mend(&world.store, bad).await;
    }
}

/// Jobs of one key, paged by the cursor of a page's last job.
async fn paging(world: &World, found: &mut Found) {
    let key = common::seed_key(&world.store).await;
    let texts = [
        "1969-07-20T20:17:40Z",
        "1999-12-31T23:59:59.999999999Z",
        "2000-01-01T00:00:00Z",
        "2026-12-26T10:00:00.000000001Z",
        "2026-12-26T10:00:00.000000002Z",
        "2026-12-26T10:00:00.000000999Z",
        "2026-12-26T10:00:00.000001Z",
        "9999-12-30T00:00:00Z",
    ];
    let mut at: Vec<Timestamp> = texts.iter().map(|text| text.parse().unwrap()).collect();
    at.push(Timestamp::MAX);
    let mut all = BTreeSet::new();
    for moment in at {
        let mut job = job(key.id);
        job.created_at = moment;
        if let Err(error) = world.store.jobs().insert(&job).await {
            found.fail(
                9,
                format!("a job of {moment}: refused: {}", short(&error)),
                "paging",
            );
            continue;
        }
        all.insert(job.id);
    }
    for limit in [1, 2] {
        let mut before = None;
        let mut seen: Vec<(Timestamp, JobId)> = Vec::new();
        for _ in 0..30 {
            let page = match world.store.jobs().list_of_key(key.id, before, limit).await {
                Ok(page) => page,
                Err(error) => {
                    found.fail(9, format!("a page failed: {}", short(&error)), "paging");
                    break;
                }
            };
            let Some(last) = page.last() else {
                break;
            };
            seen.extend(page.iter().map(|job| (job.created_at, job.id)));
            let cursor = JobCursor::of(last);
            let text = cursor.to_string();
            match text.parse::<JobCursor>() {
                Ok(read) if read == cursor => {}
                other => {
                    println!(
                        "cursor of a job of {}: {text} reads as {other:?}",
                        last.created_at
                    );
                    // No job of Kage is older than 1970.
                    if last.created_at >= Timestamp::UNIX_EPOCH {
                        found.fail(9, format!("the cursor {text} does not read back"), "paging");
                    }
                }
            }
            before = Some(cursor);
        }
        let ids: BTreeSet<JobId> = seen.iter().map(|(_, id)| *id).collect();
        let order: Vec<String> = seen.iter().map(|(at, _)| at.to_string()).collect();
        println!("pages of {limit}: {order:?}");
        if ids != all || seen.len() != all.len() {
            found.fail(
                9,
                format!(
                    "pages of {limit} gave {} rows, {} distinct, of {} jobs",
                    seen.len(),
                    ids.len(),
                    all.len()
                ),
                "paging",
            );
        }
        if !seen.is_sorted_by(|a, b| a >= b) {
            found.fail(9, format!("pages of {limit} are out of order"), "paging");
        }
    }
}

/// An attempt at a webhook that began at the last moment and took 10 ms.
async fn sum_at_the_end(world: &World, found: &mut Found) {
    let key = common::seed_key(&world.store).await;
    let job = job(key.id);
    world.store.jobs().insert(&job).await.unwrap();
    let pending = delivery(job.id, DeliveryState::Pending, common::now());
    world.store.webhooks().enqueue(&pending).await.unwrap();
    let tried = WebhookAttempt {
        delivery_id: pending.id,
        n: 1,
        started_at: Timestamp::MAX,
        duration_ms: 10,
        status: Some(200),
        error: None,
    };
    let seen = guard(async {
        got!(
            world
                .store
                .webhooks()
                .record(&tried, AttemptEnd::Delivered)
                .await
        );
        Seen::Back(Vec::new())
    })
    .await;
    match seen {
        Seen::Panicked(what) => found.fail(
            4,
            format!("webhooks.record of an attempt begun at Timestamp::MAX: panic: {what}"),
            "sum",
        ),
        Seen::Unreadable(error) => println!("record at the last moment: error: {error}"),
        _ => println!("record at the last moment: taken"),
    }
}

/// Two jobs that wait for a claim; a time of one cannot be read.
async fn claim_beside_an_unreadable_time(found: &mut Found) {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let sound = job(key.id);
    let spoiled = job(key.id);
    db.store.jobs().insert(&sound).await.unwrap();
    db.store.jobs().insert(&spoiled).await.unwrap();
    sqlx::query("UPDATE jobs SET started_at = '9999-12-31 00:00:00+00' WHERE id = $1")
        .bind(spoiled.id.as_uuid())
        .execute(db.store.pool())
        .await
        .unwrap();
    let now = common::now();
    let until = now + jiff::SignedDuration::from_mins(1);
    let claimed = db
        .store
        .jobs()
        .claim(Uuid::now_v7(), now, until, 10, &[])
        .await;
    let held: bool = sqlx::query_scalar("SELECT worker IS NOT NULL FROM jobs WHERE id = $1")
        .bind(sound.id.as_uuid())
        .fetch_one(db.store.pool())
        .await
        .unwrap();
    match claimed {
        Ok(jobs) => {
            let ids: Vec<JobId> = jobs.iter().map(|job| job.id).collect();
            println!("claim beside a job with an unreadable time: {ids:?}");
            if ids != [sound.id] {
                found.fail(10, format!("the claim gave {ids:?}"), "claim");
            }
        }
        Err(error) => found.fail(
            10,
            format!(
                "the claim failed: {}; the sound job is left held by it: {held}",
                short(&error)
            ),
            "claim",
        ),
    }
}

#[tokio::test]
async fn a_moment_comes_back_the_same_or_is_refused() {
    let db = TestDb::migrated().await;
    let dir = tempfile::tempdir().unwrap();
    let mut found = Found::default();

    for zone in ZONES {
        let world = world(&db, zone, &dir).await;
        for moment in moments() {
            keep(&world, &moment, zone, &mut found).await;
        }
    }

    let world = world(&db, "UTC", &dir).await;
    days(&world, &mut found).await;
    paging(&world, &mut found).await;
    sum_at_the_end(&world, &mut found).await;

    // Moments as bounds of queries.
    let first_year: Timestamp = "0001-01-01T00:00:00Z".parse().unwrap();
    for (at, sentence) in [(Timestamp::MIN, 6), (first_year, 3), (Timestamp::MAX, 4)] {
        let mut taken = Vec::new();
        let mut refused = Vec::new();
        for name in ASKS {
            match guard(ask(&world, name, at)).await {
                Seen::Panicked(what) => {
                    found.fail(sentence, format!("{name}({at}): panic: {what}"), "bounds");
                }
                Seen::Unreadable(error) => {
                    refused.push(name);
                    if sentence != 6 {
                        found.fail(sentence, format!("{name}({at}): {error}"), "bounds");
                    }
                }
                _ => {
                    taken.push(name);
                    if sentence == 6 {
                        found.fail(6, format!("{name}(Timestamp::MIN): taken"), "bounds");
                    }
                }
            }
        }
        println!("bounds at {at}: taken {taken:?}; refused {refused:?}");
    }

    // What the columns hold that jiff cannot.
    for name in PROBES {
        for &(table, column) in columns(name) {
            let mut errors = BTreeSet::new();
            for value in BAD_MOMENTS {
                let bad = Bad {
                    table,
                    column,
                    value,
                    kind: "timestamptz",
                };
                let now = common::now();
                let place = format!("{name}, {value}");
                match guard(probe(&world, name, now, Some(bad))).await {
                    Seen::Unreadable(error) => {
                        errors.insert(error);
                    }
                    Seen::Absent => println!("{table}.{column} = {value}: the row is not given"),
                    Seen::Back(fields) => {
                        let read: Vec<String> = fields
                            .iter()
                            .filter(|(_, kept, got)| *got != Some(*kept))
                            .map(|(field, _, got)| format!("{field} as {got:?}"))
                            .collect();
                        found.fail(
                            7,
                            format!("{table}.{column}: no error, read {read:?}"),
                            &place,
                        );
                    }
                    Seen::Refused(error) => found.fail(
                        7,
                        format!("{table}.{column}: the try could not write: {error}"),
                        &place,
                    ),
                    Seen::Panicked(what) => {
                        found.fail(7, format!("{table}.{column}: panic: {what}"), &place);
                    }
                }
                mend(&world.store, bad).await;
            }
            println!("{name}: {table}.{column} unreadable: {errors:?}");
        }
    }

    claim_beside_an_unreadable_time(&mut found).await;

    let mut lines = Vec::new();
    // Zone, sentence, what it is about and the moment, of what did not hold.
    let mut zoned = BTreeSet::new();
    for ((sentence, what), places) in &found.0 {
        let about = what.split(':').next().unwrap_or(what);
        for place in places {
            if let Some((zone, label)) = place.split_once(", ")
                && ZONES.contains(&zone)
            {
                zoned.insert((zone, *sentence, about, label));
            }
        }
        let places: Vec<&String> = places.iter().take(6).collect();
        lines.push(format!("[{sentence}] {what} (seen at {places:?})"));
    }
    // Sentence 1: what did not hold in another zone and did in UTC.
    let zone_only = zoned
        .iter()
        .filter(|(zone, sentence, about, label)| {
            *zone != "UTC" && !zoned.contains(&("UTC", *sentence, *about, *label))
        })
        .count();
    if zone_only == 0 {
        println!("PASS 1");
    } else {
        println!("FAIL 1: {zone_only} finding(s) seen in another zone and not in UTC");
    }
    for sentence in 2..=10_u8 {
        let failed = found.0.keys().filter(|(of, _)| *of == sentence).count();
        if failed == 0 {
            println!("PASS {sentence}");
        } else {
            println!("FAIL {sentence}: {failed} finding(s)");
        }
    }
    for line in &lines {
        println!("{line}");
    }
    assert!(lines.is_empty(), "{} findings:\n{}", lines.len(), lines.join("\n"));
}
