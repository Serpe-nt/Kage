// try: every word of every enum, written through the repo that owns its column and read back
// crate: kage-store
// limit: 10m
//! The words of sentences 1 to 15 are the ones the texts name (spec, OpenAPI,
//! runbooks). 16 is every other enum column of the schema; 17 holds each
//! CHECK of a list of words against the list the code reads. The numbers in
//! the output are those.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout,
    clippy::too_many_lines,
    missing_docs
)]

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt::Debug;

use common::{TestDb, now};
use jiff::SignedDuration;
use kage_core::alert::AlertSeverity;
use kage_core::config::ArtifactsConfig;
use kage_core::domain::{
    ArtifactEncoding, ArtifactKind, ArtifactRef, Attempt, AuditActor, AuditEvent, AuditOutcome,
    BandwidthUsage, BreakerState, ClaimedOs, CookieSameSite, CoolingReason, DeliveryState,
    DomainBreaker, Engine, Exit, FetchRecord, FrontierEntry, FrontierSource, FrontierState,
    HealthEvent, HealthFailure, HttpCookie, Job, JobItem, JobItemState, JobKind, JobOrigin,
    JobState, Level, Persona, PersonaDomainState, PersonaState, PersonaSummary, Proxy, ProxyHealth,
    ProxyProviderKind, ProxyReplacement, ProxyScheme, ProxyState, Render, ReplaceReason,
    RequestRecord, Scope, SelftestRun, SubjectKind, Timing, Visit, WebhookAttempt, WebhookDelivery,
    WebhookEvent, hour_of,
};
use kage_core::duration::HumanDuration;
use kage_core::ids::{
    ApiKeyId, ArtifactId, AttemptId, AuditEventId, FrontierId, HealthEventId, JobId, JobItemId,
    PersonaId, ProxyId, RequestId, ResultId, SelftestRunId, WebhookDeliveryId,
};
use kage_core::outcome::Outcome;
use kage_store::repo::AttemptEnd;
use kage_store::{ArtifactStore, NewArtifact, Store};
use serde_json::json;

type Back<T> = Result<T, Box<dyn Error>>;

#[derive(Default)]
struct Report {
    tried: BTreeMap<u32, u32>,
    failed: Vec<(u32, String)>,
}

impl Report {
    fn fail(&mut self, n: u32, what: String) {
        println!("not ok {n} {what}");
        self.failed.push((n, what));
    }

    /// One word: what was written and what came back.
    fn back<T: PartialEq + Debug>(&mut self, n: u32, place: &str, wrote: T, read: Back<T>) {
        *self.tried.entry(n).or_default() += 1;
        match read {
            Ok(read) if read == wrote => {}
            Ok(read) => self.fail(n, format!("{place}: wrote {wrote:?}, read {read:?}")),
            Err(error) => self.fail(n, format!("{place}: wrote {wrote:?}, got {error:?}")),
        }
    }

    /// The words the texts name against the words the code has.
    fn named(&mut self, n: u32, what: &str, code: &[&str], text: &[&str]) {
        let code: BTreeSet<&str> = code.iter().copied().collect();
        let text: BTreeSet<&str> = text.iter().copied().collect();
        if code != text {
            self.fail(
                n,
                format!("{what}: the texts name {text:?}, the code has {code:?}"),
            );
        }
    }
}

fn words<T: Copy>(all: &[T], as_str: fn(T) -> &'static str) -> Vec<&'static str> {
    all.iter().map(|value| as_str(*value)).collect()
}

fn new_proxy() -> Proxy {
    common::proxy(&format!("ref-{}", ProxyId::new()))
}

async fn write_proxy(store: &Store, proxy: &Proxy) -> Back<Proxy> {
    store.proxies().insert(proxy).await?;
    Ok(store.proxies().get(proxy.id).await?.ok_or("no row")?)
}

async fn change_proxy(store: &Store, id: ProxyId, change: impl FnOnce(&mut Proxy)) -> Back<Proxy> {
    store.proxies().modify(id, change).await?.ok_or("no row")?;
    Ok(store.proxies().get(id).await?.ok_or("no row")?)
}

/// A persona behind a proxy of its own.
async fn new_persona(store: &Store) -> Persona {
    let proxy = new_proxy();
    store.proxies().insert(&proxy).await.unwrap();
    common::persona(proxy.id)
}

async fn write_persona(store: &Store, persona: &Persona) -> Back<Persona> {
    store.personas().insert(persona).await?;
    Ok(store.personas().get(persona.id).await?.ok_or("no row")?)
}

async fn change_persona(
    store: &Store,
    id: PersonaId,
    change: impl FnOnce(&mut Persona),
) -> Back<Persona> {
    store.personas().modify(id, change).await?.ok_or("no row")?;
    Ok(store.personas().get(id).await?.ok_or("no row")?)
}

fn job(key: ApiKeyId, kind: JobKind, state: JobState) -> Job {
    Job {
        id: JobId::new(),
        api_key_id: key,
        kind,
        state,
        spec: json!({}),
        idempotency_key: None,
        idempotency_hash: None,
        idempotency_until: None,
        origin: JobOrigin::Api,
        webhook_url: None,
        webhook_secret: None,
        items_total: 0,
        items_succeeded: 0,
        items_failed: 0,
        items_cancelled: 0,
        lost_leases: 0,
        cancel_requested: false,
        error: None,
        deadline: None,
        paused_until: None,
        paused_reason: None,
        created_at: now(),
        started_at: None,
        finished_at: None,
    }
}

async fn write_job(store: &Store, job: &Job) -> Back<Job> {
    store.jobs().insert(job).await?;
    Ok(store.jobs().get(job.id).await?.ok_or("no row")?)
}

async fn change_job(store: &Store, job: &Job) -> Back<Job> {
    if !store.jobs().update(job).await? {
        return Err("no row".into());
    }
    Ok(store.jobs().get(job.id).await?.ok_or("no row")?)
}

fn item(job: JobId, seq: u64) -> JobItem {
    JobItem {
        id: JobItemId::new(),
        job_id: job,
        seq,
        state: JobItemState::Queued,
        input: json!({}),
        site: None,
        request_id: None,
        outcome: None,
        output: None,
        error: None,
        not_before: None,
        claims: 0,
        created_at: now(),
        started_at: None,
        finished_at: None,
    }
}

async fn read_item(store: &Store, job: JobId, seq: u64) -> Back<JobItem> {
    let items = store.job_items().list(job, None, 100).await?;
    Ok(items
        .into_iter()
        .find(|item| item.seq == seq)
        .ok_or("no row")?)
}

async fn write_item(store: &Store, item: &JobItem) -> Back<JobItem> {
    store.job_items().insert(item).await?;
    read_item(store, item.job_id, item.seq).await
}

async fn change_item(store: &Store, item: &JobItem) -> Back<JobItem> {
    if !store.job_items().update(item).await? {
        return Err("no row".into());
    }
    read_item(store, item.job_id, item.seq).await
}

async fn write_request(store: &Store, request: &RequestRecord) -> Back<RequestRecord> {
    store.requests().insert(request).await?;
    Ok(store.requests().get(request.id).await?.ok_or("no row")?)
}

fn attempt(request: RequestId, n: u32, persona: PersonaId) -> Attempt {
    Attempt {
        id: AttemptId::new(),
        request_id: request,
        n,
        persona_id: Some(persona),
        engine: Some(Engine::Chromium),
        exit: None,
        render: Render::Browser,
        started_at: now(),
        finished_at: now(),
        status: Some(200),
        final_url: None,
        redirects: Vec::new(),
        truncated: false,
        outcome: Outcome::Ok,
        block: None,
        timing: Timing {
            dns_ms: None,
            connect_ms: None,
            tls_ms: None,
            ttfb_ms: None,
            dom_content_loaded_ms: None,
            load_ms: None,
            total_ms: 5,
        },
        seed: None,
        reason: None,
        patience_ms: None,
        is_final: false,
    }
}

async fn write_attempt(store: &Store, attempt: &Attempt) -> Back<Attempt> {
    store.attempts().insert(attempt).await?;
    let all = store
        .attempts()
        .list_for_request(attempt.request_id)
        .await?;
    Ok(all
        .into_iter()
        .find(|read| read.id == attempt.id)
        .ok_or("no row")?)
}

fn result(request: RequestId, outcome: Outcome) -> FetchRecord {
    FetchRecord {
        id: ResultId::new(),
        request_id: request,
        outcome,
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
        cached: false,
        cached_at: None,
        reason: None,
        visit: Visit::default(),
        created_at: now(),
    }
}

async fn write_result(store: &Store, record: &FetchRecord) -> Back<FetchRecord> {
    store.results().insert(record).await?;
    Ok(store.results().get(record.id).await?.ok_or("no row")?)
}

fn delivery(job: JobId, event: WebhookEvent, state: DeliveryState) -> WebhookDelivery {
    let pending = state == DeliveryState::Pending;
    WebhookDelivery {
        id: WebhookDeliveryId::new(),
        job_id: job,
        event,
        origin: "http://hooks.example:80".to_owned(),
        body: "{}".to_owned(),
        state,
        attempts: 0,
        next_attempt_at: pending.then(now),
        created_at: now(),
        finished_at: (!pending).then(now),
    }
}

async fn read_delivery(store: &Store, id: WebhookDeliveryId) -> Back<WebhookDelivery> {
    Ok(store.webhooks().get(id).await?.ok_or("no row")?)
}

async fn write_delivery(store: &Store, delivery: &WebhookDelivery) -> Back<WebhookDelivery> {
    store.webhooks().enqueue(delivery).await?;
    read_delivery(store, delivery.id).await
}

async fn record_end(store: &Store, id: WebhookDeliveryId, end: AttemptEnd) -> Back<DeliveryState> {
    let attempt = WebhookAttempt {
        delivery_id: id,
        n: 1,
        started_at: now(),
        duration_ms: 10,
        status: Some(200),
        error: None,
    };
    store.webhooks().record(&attempt, end).await?;
    Ok(read_delivery(store, id).await?.state)
}

/// The words a CHECK of one column lists.
async fn checked_words(store: &Store, table: &str, column: &str) -> Back<BTreeSet<String>> {
    let definitions: Vec<String> = sqlx::query_scalar(
        "SELECT pg_get_constraintdef(c.oid) FROM pg_constraint c
         JOIN pg_attribute a ON a.attrelid = c.conrelid AND a.attnum = c.conkey[1]
         WHERE c.contype = 'c' AND cardinality(c.conkey) = 1
           AND c.conrelid = to_regclass($1) AND a.attname = $2",
    )
    .bind(table)
    .bind(column)
    .fetch_all(store.pool())
    .await?;
    Ok(definitions
        .iter()
        .flat_map(|definition| definition.split('\'').skip(1).step_by(2))
        .map(str::to_owned)
        .collect())
}

#[tokio::test]
async fn every_word_of_every_enum_is_stored_and_read_back() {
    let db = TestDb::migrated().await;
    let store = &db.store;
    let mut report = Report::default();

    // 1: proxy provider, and the list of one provider finds it.
    report.named(
        1,
        "proxy provider",
        &words(ProxyProviderKind::ALL, ProxyProviderKind::as_str),
        &["webshare", "static", "list_url", "host"],
    );
    for &provider in ProxyProviderKind::ALL {
        let mut proxy = new_proxy();
        proxy.provider = provider;
        let read = write_proxy(store, &proxy).await.map(|p| p.provider);
        report.back(1, "proxies.provider", provider, read);
        let found: Back<bool> = store
            .proxies()
            .list_live(Some(provider))
            .await
            .map(|all| all.iter().any(|p| p.id == proxy.id))
            .map_err(Into::into);
        report.back(1, "proxies listed by provider", true, found);
    }

    // 2: proxy state, stored new, listed by its word, and walked through.
    report.named(
        2,
        "proxy state",
        &words(ProxyState::ALL, ProxyState::as_str),
        &[
            "new",
            "healthy",
            "degraded",
            "backoff",
            "replacing",
            "retired",
        ],
    );
    let walked = new_proxy();
    store.proxies().insert(&walked).await.unwrap();
    for &state in ProxyState::ALL {
        let mut proxy = new_proxy();
        proxy.state = state;
        let read = write_proxy(store, &proxy).await.map(|p| p.state);
        report.back(2, "proxies.state (insert)", state, read);
        let found: Back<bool> = store
            .proxies()
            .list(Some(state))
            .await
            .map(|all| all.iter().any(|p| p.id == proxy.id))
            .map_err(Into::into);
        report.back(2, "proxies listed by state", true, found);
        let read = change_proxy(store, walked.id, |p| p.state = state).await;
        report.back(2, "proxies.state (modify)", state, read.map(|p| p.state));
    }

    // 3: replacement reason. 4: scheme.
    report.named(
        3,
        "replacement reason",
        &words(ReplaceReason::ALL, ReplaceReason::as_str),
        &["unreachable", "reputation", "operator"],
    );
    for &reason in ReplaceReason::ALL {
        let replacement = ProxyReplacement {
            requested_at: now(),
            reason,
            ticket: Some("t-1".to_owned()),
        };
        let mut proxy = new_proxy();
        proxy.replacement = Some(replacement.clone());
        let read = write_proxy(store, &proxy).await;
        let read = read.map(|p| p.replacement.map(|r| r.reason));
        report.back(3, "proxies.replacement_reason (insert)", Some(reason), read);
        let read = change_proxy(store, walked.id, |p| p.replacement = Some(replacement)).await;
        let read = read.map(|p| p.replacement.map(|r| r.reason));
        report.back(3, "proxies.replacement_reason (modify)", Some(reason), read);
    }
    report.named(
        4,
        "proxy scheme",
        &words(ProxyScheme::ALL, ProxyScheme::as_str),
        &["http"],
    );
    for &scheme in ProxyScheme::ALL {
        let mut proxy = new_proxy();
        proxy.scheme = scheme;
        let read = write_proxy(store, &proxy).await.map(|p| p.scheme);
        report.back(4, "proxies.scheme", scheme, read);
    }

    // 5: engine and claimed system.
    report.named(
        5,
        "engine",
        &words(Engine::ALL, Engine::as_str),
        &["chromium", "firefox"],
    );
    report.named(
        5,
        "claimed system",
        &words(ClaimedOs::ALL, ClaimedOs::as_str),
        &["windows", "macos", "linux"],
    );
    for &engine in Engine::ALL {
        for &os in ClaimedOs::ALL {
            let mut persona = new_persona(store).await;
            persona.engine = engine;
            persona.claimed_os = os;
            let read = write_persona(store, &persona).await;
            let read = read.map(|p| (p.engine, p.claimed_os));
            report.back(5, "personas.engine, claimed_os", (engine, os), read);
        }
    }

    // 6: persona state and cooling reason.
    report.named(
        6,
        "persona state",
        &words(PersonaState::ALL, PersonaState::as_str),
        &["active", "cooling", "retired"],
    );
    report.named(
        6,
        "cooling reason",
        &words(CoolingReason::ALL, CoolingReason::as_str),
        &["proxy_backoff", "selftest_failed", "geo_changed"],
    );
    let walked_persona = new_persona(store).await;
    store.personas().insert(&walked_persona).await.unwrap();
    for &reason in CoolingReason::ALL {
        let wrote = (PersonaState::Cooling, Some(reason));
        let mut persona = new_persona(store).await;
        persona.state = PersonaState::Cooling;
        persona.cooling_reason = Some(reason);
        let read = write_persona(store, &persona).await;
        let read = read.map(|p| (p.state, p.cooling_reason));
        report.back(6, "personas cooling (insert)", wrote, read);
        let read = change_persona(store, walked_persona.id, |p| {
            p.state = PersonaState::Cooling;
            p.cooling_reason = Some(reason);
        })
        .await;
        let read = read.map(|p| (p.state, p.cooling_reason));
        report.back(6, "personas cooling (modify)", wrote, read);
        let found: Back<bool> = store
            .personas()
            .list(Some(PersonaState::Cooling))
            .await
            .map(|all| all.iter().any(|p| p.id == persona.id))
            .map_err(Into::into);
        report.back(6, "personas listed as cooling", true, found);
    }
    let read = change_persona(store, walked_persona.id, |p| {
        p.state = PersonaState::Active;
        p.cooling_reason = None;
    })
    .await;
    let read = read.map(|p| (p.state, p.cooling_reason));
    report.back(
        6,
        "personas active again",
        (PersonaState::Active, None),
        read,
    );

    // 7: retire reason (a text column), with the state `retired`.
    for reason in [
        "proxy_retired",
        "regenerated",
        "operator",
        "declaration_changed",
        "undeclared",
        "exit_shared",
    ] {
        let persona = new_persona(store).await;
        store.personas().insert(&persona).await.unwrap();
        let read = change_persona(store, persona.id, |p| {
            p.state = PersonaState::Retired;
            p.retired_at = Some(now());
            p.retire_reason = Some(reason.to_owned());
        })
        .await;
        let read = read.map(|p| (p.state, p.retire_reason));
        let wrote = (PersonaState::Retired, Some(reason.to_owned()));
        report.back(7, "personas.retire_reason", wrote, read);
    }

    // 11: key scopes, each alone and all at once.
    report.named(
        11,
        "scope",
        &words(Scope::ALL, Scope::as_str),
        &["fetch", "jobs", "crawl", "sessions", "admin"],
    );
    let each = Scope::ALL.iter().map(|&scope| vec![scope]);
    for scopes in each.chain([Scope::ALL.to_vec()]) {
        let key = common::api_key(&format!("key-{}", ApiKeyId::new()), &scopes);
        let read: Back<_> = match store.api_keys().insert(&key).await {
            Err(error) => Err(error.into()),
            Ok(()) => match store.api_keys().get(key.id).await {
                Ok(Some(read)) => Ok(read.scopes),
                Ok(None) => Err("no row".into()),
                Err(error) => Err(error.into()),
            },
        };
        report.back(11, "api_keys.scopes", key.scopes.clone(), read);
    }
    let key = common::seed_key(store).await;

    // 8: job kind, state and origin.
    report.named(
        8,
        "job type",
        &words(JobKind::ALL, JobKind::as_str),
        &["batch", "flow", "crawl"],
    );
    report.named(
        8,
        "job state",
        &words(JobState::ALL, JobState::as_str),
        &[
            "queued",
            "running",
            "paused",
            "succeeded",
            "partial",
            "failed",
            "cancelled",
        ],
    );
    for &kind in JobKind::ALL {
        for &state in JobState::ALL {
            let wrote = job(key.id, kind, state);
            let read = write_job(store, &wrote).await.map(|j| (j.kind, j.state));
            report.back(8, "jobs.kind, state (insert)", (kind, state), read);
        }
    }
    let mut walked_job = job(key.id, JobKind::Batch, JobState::Queued);
    store.jobs().insert(&walked_job).await.unwrap();
    for &state in JobState::ALL {
        walked_job.state = state;
        let read = change_job(store, &walked_job).await.map(|j| j.state);
        report.back(8, "jobs.state (update)", state, read);
    }
    for &origin in JobOrigin::ALL {
        let mut wrote = job(key.id, JobKind::Batch, JobState::Queued);
        wrote.origin = origin;
        let read = write_job(store, &wrote).await.map(|j| j.origin);
        report.back(8, "jobs.origin", origin, read);
    }
    let counted: Back<bool> = store
        .jobs()
        .counts()
        .await
        .map(|counts| !counts.is_empty())
        .map_err(Into::into);
    report.back(8, "jobs counted by kind and state", true, counted);

    // 10: why a job is paused (a text column).
    let mut paused = job(key.id, JobKind::Batch, JobState::Paused);
    store.jobs().insert(&paused).await.unwrap();
    for reason in [
        "domain_paused",
        "bandwidth_exhausted",
        "egress_unsafe",
        "budget_exhausted",
        "no_persona",
        "server_errors",
        "request_under_way",
        "store",
        "error",
    ] {
        paused.paused_reason = Some(reason.to_owned());
        let read = change_job(store, &paused).await.map(|j| j.paused_reason);
        report.back(10, "jobs.paused_reason", Some(reason.to_owned()), read);
    }

    // 9: item state.
    report.named(
        9,
        "item state",
        &words(JobItemState::ALL, JobItemState::as_str),
        &["queued", "running", "succeeded", "failed", "cancelled"],
    );
    let items = job(key.id, JobKind::Batch, JobState::Queued);
    store.jobs().insert(&items).await.unwrap();
    let mut walked_item = item(items.id, 0);
    store.job_items().insert(&walked_item).await.unwrap();
    let mut seq = 0;
    for &state in JobItemState::ALL {
        seq += 1;
        let mut wrote = item(items.id, seq);
        wrote.state = state;
        let read = write_item(store, &wrote).await.map(|i| i.state);
        report.back(9, "job_items.state (insert)", state, read);
        walked_item.state = state;
        let read = change_item(store, &walked_item).await.map(|i| i.state);
        report.back(9, "job_items.state (update)", state, read);
    }

    // 12: every outcome, in every column that holds one.
    report.named(
        12,
        "outcome",
        &words(&Outcome::ALL, Outcome::as_str),
        &[
            "ok",
            "challenge_passed",
            "challenge_failed",
            "captcha",
            "rate_limited",
            "forbidden",
            "soft_block",
            "provider_error",
            "timeout",
            "ssrf_denied",
        ],
    );
    let persona = common::seed_persona(store).await;
    for (index, outcome) in Outcome::ALL.into_iter().enumerate() {
        let mut request = common::request(Some(key.id));
        request.outcome = Some(outcome);
        let read = write_request(store, &request).await.map(|r| r.outcome);
        report.back(12, "requests.outcome (insert)", Some(outcome), read);

        let mut tried = attempt(request.id, 1, persona.id);
        tried.outcome = outcome;
        let read = write_attempt(store, &tried).await.map(|a| a.outcome);
        report.back(12, "attempts.outcome", outcome, read);

        // The result also ends its request with the outcome.
        let request = common::request(Some(key.id));
        store.requests().insert(&request).await.unwrap();
        let read = write_result(store, &result(request.id, outcome)).await;
        report.back(12, "results.outcome", outcome, read.map(|r| r.outcome));
        let read: Back<_> = store
            .requests()
            .get(request.id)
            .await
            .map(|r| r.and_then(|r| r.outcome))
            .map_err(Into::into);
        report.back(
            12,
            "requests.outcome (by the result)",
            Some(outcome),
            read,
        );

        let domain = format!("outcome-{index}.example");
        let state = PersonaDomainState {
            persona_id: persona.id,
            domain: domain.clone(),
            cooldown_until: None,
            requests_today: 1,
            counter_day: None,
            last_request_at: None,
            last_outcome: Some(outcome),
            block_count_24h: 0,
            block_window_started_at: None,
            led_by: Vec::new(),
        };
        let read: Back<_> = match store.persona_domain_state().upsert(&state).await {
            Err(error) => Err(error.into()),
            Ok(()) => store
                .persona_domain_state()
                .get(persona.id, &domain)
                .await
                .map(|s| s.and_then(|s| s.last_outcome))
                .map_err(Into::into),
        };
        report.back(
            12,
            "persona_domain_state.last_outcome",
            Some(outcome),
            read,
        );

        seq += 1;
        let mut wrote = item(items.id, seq);
        wrote.outcome = Some(outcome);
        let read = write_item(store, &wrote).await.map(|i| i.outcome);
        report.back(12, "job_items.outcome (insert)", Some(outcome), read);
        walked_item.outcome = Some(outcome);
        let read = change_item(store, &walked_item).await.map(|i| i.outcome);
        report.back(12, "job_items.outcome (update)", Some(outcome), read);
    }

    // 13: render of an attempt, with each engine.
    report.named(
        13,
        "render",
        &words(Render::ALL, Render::as_str),
        &["http", "browser"],
    );
    let request = common::request(Some(key.id));
    store.requests().insert(&request).await.unwrap();
    let mut n = 0;
    for &render in Render::ALL {
        for &engine in Engine::ALL {
            n += 1;
            let mut tried = attempt(request.id, n, persona.id);
            tried.render = render;
            tried.engine = Some(engine);
            let read = write_attempt(store, &tried).await;
            let read = read.map(|a| (a.render, a.engine));
            report.back(13, "attempts.render, engine", (render, Some(engine)), read);
        }
    }

    // 14: webhook event and delivery state, stored and as an attempt ends.
    report.named(
        14,
        "webhook event",
        &words(WebhookEvent::ALL, WebhookEvent::as_str),
        &["job.completed", "job.failed", "job.progress"],
    );
    report.named(
        14,
        "delivery state",
        &words(DeliveryState::ALL, DeliveryState::as_str),
        &["pending", "delivered", "failed", "superseded"],
    );
    for &event in WebhookEvent::ALL {
        for &state in DeliveryState::ALL {
            let told = job(key.id, JobKind::Batch, JobState::Running);
            store.jobs().insert(&told).await.unwrap();
            let wrote = delivery(told.id, event, state);
            let read = write_delivery(store, &wrote).await;
            let read = read.map(|d| (d.event, d.state));
            report.back(14, "webhook_deliveries (enqueue)", (event, state), read);
        }
    }
    for (end, state) in [
        (AttemptEnd::Delivered, DeliveryState::Delivered),
        (
            AttemptEnd::Retry(now() + SignedDuration::from_hours(1)),
            DeliveryState::Pending,
        ),
        (AttemptEnd::Failed, DeliveryState::Failed),
    ] {
        let told = job(key.id, JobKind::Batch, JobState::Running);
        store.jobs().insert(&told).await.unwrap();
        let wrote = delivery(told.id, WebhookEvent::JobFailed, DeliveryState::Pending);
        store.webhooks().enqueue(&wrote).await.unwrap();
        let read = record_end(store, wrote.id, end).await;
        report.back(14, "webhook_deliveries.state (record)", state, read);
    }
    let told = job(key.id, JobKind::Batch, JobState::Running);
    store.jobs().insert(&told).await.unwrap();
    let first = delivery(told.id, WebhookEvent::JobProgress, DeliveryState::Pending);
    let later = delivery(told.id, WebhookEvent::JobProgress, DeliveryState::Pending);
    store.webhooks().enqueue(&first).await.unwrap();
    store.webhooks().enqueue(&later).await.unwrap();
    let read = read_delivery(store, first.id).await.map(|d| d.state);
    report.back(
        14,
        "a progress event overtaken",
        DeliveryState::Superseded,
        read,
    );

    // 15: how a crawl found an address, and the frontier's own states.
    report.named(
        15,
        "how found",
        &words(FrontierSource::ALL, FrontierSource::as_str),
        &["seed", "sitemap", "link"],
    );
    println!(
        "NOT TRIED 15: how reached, why a crawl ended and the sitemap states are members of JSON \
         documents, not enum columns of the store"
    );
    let crawl = job(key.id, JobKind::Crawl, JobState::Queued);
    store.jobs().insert(&crawl).await.unwrap();
    let lease = common::hold(store, crawl.id, now()).await;
    let mut position = 0;
    for &source in FrontierSource::ALL {
        let following = FrontierState::ALL.iter().cycle().skip(1);
        for (&state, &next) in FrontierState::ALL.iter().zip(following) {
            position += 1;
            let mut entry = FrontierEntry {
                id: FrontierId::new(),
                job_id: crawl.id,
                seq: position,
                url: format!("https://example.org/{position}"),
                url_key: format!("example.org/{position}"),
                site: "example.org".to_owned(),
                depth: 0,
                state,
                skip_reason: (state == FrontierState::Skipped).then(|| "max_pages".to_owned()),
                source,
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
                lastmod: None,
                item_id: None,
                created_at: now(),
                fetched_at: None,
            };
            // Saved, then saved again in the next state.
            for state in [state, next] {
                entry.state = state;
                entry.skip_reason =
                    (state == FrontierState::Skipped).then(|| "max_pages".to_owned());
                let read: Back<_> = match store
                    .crawl_frontier()
                    .save(lease, std::slice::from_ref(&entry))
                    .await
                {
                    Err(error) => Err(error.into()),
                    Ok(()) => match store.crawl_frontier().all(crawl.id).await {
                        Ok(all) => all
                            .into_iter()
                            .find(|read| read.seq == position)
                            .map(|read| (read.state, read.source))
                            .ok_or_else(|| "no row".into()),
                        Err(error) => Err(error.into()),
                    },
                };
                report.back(15, "crawl_frontier.state, source", (state, source), read);
            }
        }
    }
    for &state in FrontierState::ALL {
        let counted: Back<bool> = store
            .crawl_frontier()
            .count(crawl.id, state)
            .await
            .map(|count| count > 0)
            .map_err(Into::into);
        report.back(15, "crawl_frontier counted by state", true, counted);
    }

    // 16: every other enum column of the schema.
    for level in Level::ALL {
        let mut request = common::request(Some(key.id));
        request.level = level;
        let read = write_request(store, &request).await.map(|r| r.level);
        report.back(16, "requests.level", level, read);
    }

    let request = common::request(Some(key.id));
    store.requests().insert(&request).await.unwrap();
    for (n, &exit) in (1..).zip(Exit::ALL) {
        let mut tried = attempt(request.id, n, persona.id);
        tried.persona_id = None;
        tried.engine = None;
        tried.exit = Some(exit);
        tried.render = Render::Http;
        let read = write_attempt(store, &tried).await.map(|a| a.exit);
        report.back(16, "attempts.exit", Some(exit), read);
    }

    // The enums inside a result's JSON columns.
    for &engine in Engine::ALL {
        for &os in ClaimedOs::ALL {
            let request = common::request(Some(key.id));
            store.requests().insert(&request).await.unwrap();
            let mut record = result(request.id, Outcome::Ok);
            record.persona = Some(PersonaSummary {
                id: persona.id,
                engine,
                claimed_os: os,
                country: None,
            });
            let read = write_result(store, &record).await;
            let read = read.map(|r| r.persona.map(|p| (p.engine, p.claimed_os)));
            report.back(16, "results.persona", Some((engine, os)), read);
        }
    }
    for &kind in ArtifactKind::ALL {
        let request = common::request(Some(key.id));
        store.requests().insert(&request).await.unwrap();
        let mut record = result(request.id, Outcome::Ok);
        record.artifacts = vec![ArtifactRef {
            kind,
            id: ArtifactId::new(),
        }];
        let read = write_result(store, &record).await;
        let read = read.map(|r| r.artifacts.first().map(|a| a.kind));
        report.back(16, "results.artifacts", Some(kind), read);
    }
    for &failure in HealthFailure::ALL {
        let health = json!({ "checked_at": now(), "reachable": false, "failure": failure });
        let mut proxy = new_proxy();
        proxy.last_health = Some(serde_json::from_value::<ProxyHealth>(health).unwrap());
        let read = write_proxy(store, &proxy).await;
        let read = read.map(|p| p.last_health.and_then(|h| h.failure));
        report.back(16, "proxies.last_health.failure", Some(failure), read);
    }

    let dir = tempfile::tempdir().unwrap();
    let artifacts = ArtifactStore::new(
        store.clone(),
        &ArtifactsConfig {
            dir: dir.path().join("artifacts"),
            retention_days: 14,
            gzip_min_bytes: 16,
            sweep_interval: HumanDuration::from_hours(1),
        },
    );
    let mut encodings = BTreeSet::new();
    for &kind in ArtifactKind::ALL {
        for (content_type, encoding) in [
            ("text/html", ArtifactEncoding::Gzip),
            ("image/png", ArtifactEncoding::Identity),
        ] {
            let new = NewArtifact {
                kind,
                content_type,
                request_id: None,
                bytes: b"the same sixty four bytes or so, for every one of the artifacts",
            };
            let read: Back<_> = match artifacts.put(new, now()).await {
                Err(error) => Err(error.into()),
                Ok(put) => match store.artifacts().get(put.id).await {
                    Ok(Some(read)) => Ok((read.kind, read.encoding)),
                    Ok(None) => Err("no row".into()),
                    Err(error) => Err(error.into()),
                },
            };
            report.back(16, "artifacts.kind, encoding", (kind, encoding), read);
            encodings.insert(encoding.as_str());
        }
    }
    report.named(
        16,
        "encodings tried",
        &words(ArtifactEncoding::ALL, ArtifactEncoding::as_str),
        &encodings.into_iter().collect::<Vec<_>>(),
    );

    let same_sites = CookieSameSite::ALL.iter().map(|&same_site| Some(same_site));
    for same_site in same_sites.chain([None]) {
        let cookie = HttpCookie {
            domain: "example.org".to_owned(),
            host_only: true,
            path: "/".to_owned(),
            name: "c".to_owned(),
            value: "1".to_owned(),
            secure: true,
            http_only: false,
            same_site,
            expires_at: None,
            created_at: now(),
            last_used_at: now(),
        };
        let jar = store.http_cookies();
        let read: Back<_> = match jar
            .replace(persona.proxy_id, Some(persona.id), &[cookie])
            .await
        {
            Err(error) => Err(error.into()),
            Ok(()) => match jar.list(persona.proxy_id, Some(persona.id)).await {
                Ok(all) => all
                    .first()
                    .map(|read| read.same_site)
                    .ok_or_else(|| "no row".into()),
                Err(error) => Err(error.into()),
            },
        };
        report.back(16, "http_cookies.same_site", same_site, read);
    }

    // Each breaker is stored in one state and then turned into the other.
    for &first in BreakerState::ALL {
        for &state in BreakerState::ALL {
            let domain = format!("{first:?}-{state:?}.example").to_lowercase();
            for state in [first, state] {
                let breaker = DomainBreaker {
                    domain: domain.clone(),
                    state,
                    block_count_1h: 1,
                    window_started_at: None,
                    paused_until: None,
                    trips: 0,
                    trial_started_at: None,
                    updated_at: now(),
                };
                let read: Back<_> = match store.domain_breakers().upsert(&breaker).await {
                    Err(error) => Err(error.into()),
                    Ok(()) => match store.domain_breakers().get(&domain).await {
                        Ok(Some(read)) => Ok(read.state),
                        Ok(None) => Err("no row".into()),
                        Err(error) => Err(error.into()),
                    },
                };
                report.back(16, "domain_breakers.state", state, read);
            }
        }
    }

    let hour = hour_of(now());
    for (bytes, &egress) in (1000..).zip(Exit::ALL) {
        let usage = BandwidthUsage {
            hour,
            persona_id: Some(persona.id),
            egress,
            domain: "example.org".to_owned(),
            bytes_up: bytes,
            bytes_down: 1,
        };
        let read: Back<_> = match store.bandwidth().add(&[usage]).await {
            Err(error) => Err(error.into()),
            Ok(()) => store
                .bandwidth()
                .total_since(hour, egress)
                .await
                .map(|traffic| traffic.bytes_up)
                .map_err(Into::into),
        };
        report.back(16, "bandwidth_usage.egress", bytes, read);
    }

    let actors = [AuditActor::ApiKey(key.id), AuditActor::Cli, AuditActor::System];
    for actor in actors {
        for &outcome in AuditOutcome::ALL {
            let event = AuditEvent {
                id: AuditEventId::new(),
                at: now(),
                actor,
                action: "try.052".to_owned(),
                target: None,
                outcome,
                details: json!({}),
            };
            let read: Back<_> = match store.audit_events().insert(&event).await {
                Err(error) => Err(error.into()),
                Ok(()) => match store.audit_events().list(None, 100).await {
                    Ok(all) => all
                        .into_iter()
                        .find(|read| read.id == event.id)
                        .map(|read| (read.actor, read.outcome))
                        .ok_or_else(|| "no row".into()),
                    Err(error) => Err(error.into()),
                },
            };
            report.back(16, "audit_events.actor, outcome", (actor, outcome), read);
        }
    }

    let severities = [
        AlertSeverity::Info,
        AlertSeverity::Warning,
        AlertSeverity::Critical,
    ];
    for &subject in SubjectKind::ALL {
        for severity in severities {
            let event = HealthEvent {
                id: HealthEventId::new(),
                at: now(),
                subject_kind: subject,
                subject_id: None,
                kind: "try_052".to_owned(),
                severity,
                details: json!({}),
            };
            let read: Back<_> = match store.health_events().insert(&event).await {
                Err(error) => Err(error.into()),
                Ok(()) => match store.health_events().recent(Some(subject), 100).await {
                    Ok(all) => all
                        .into_iter()
                        .find(|read| read.id == event.id)
                        .map(|read| (read.subject_kind, read.severity))
                        .ok_or_else(|| "no row".into()),
                    Err(error) => Err(error.into()),
                },
            };
            report.back(16, "health_events", (subject, severity), read);
        }
    }

    for &engine in Engine::ALL {
        for &render in Render::ALL {
            let run = SelftestRun {
                id: SelftestRunId::new(),
                persona_id: persona.id,
                engine,
                render,
                started_at: now(),
                finished_at: now(),
                passed: true,
                score: Some(100.0),
                findings: json!([]),
            };
            let read: Back<_> = match store.selftest_runs().insert(&run).await {
                Err(error) => Err(error.into()),
                Ok(()) => match store.selftest_runs().latest(persona.id, render).await {
                    Ok(Some(read)) => Ok((read.engine, read.render)),
                    Ok(None) => Err("no row".into()),
                    Err(error) => Err(error.into()),
                },
            };
            report.back(16, "selftest_runs.engine, render", (engine, render), read);
        }
    }

    // 17: a CHECK lists exactly the words the code reads.
    let outcomes = words(&Outcome::ALL, Outcome::as_str);
    let engines = words(Engine::ALL, Engine::as_str);
    let renders = words(Render::ALL, Render::as_str);
    let exits = words(Exit::ALL, Exit::as_str);
    let columns: Vec<(&str, &str, Vec<&str>)> = vec![
        (
            "proxies",
            "provider",
            words(ProxyProviderKind::ALL, ProxyProviderKind::as_str),
        ),
        (
            "proxies",
            "scheme",
            words(ProxyScheme::ALL, ProxyScheme::as_str),
        ),
        (
            "proxies",
            "state",
            words(ProxyState::ALL, ProxyState::as_str),
        ),
        (
            "proxies",
            "replacement_reason",
            words(ReplaceReason::ALL, ReplaceReason::as_str),
        ),
        ("personas", "engine", engines.clone()),
        (
            "personas",
            "claimed_os",
            words(ClaimedOs::ALL, ClaimedOs::as_str),
        ),
        (
            "personas",
            "state",
            words(PersonaState::ALL, PersonaState::as_str),
        ),
        (
            "personas",
            "cooling_reason",
            words(CoolingReason::ALL, CoolingReason::as_str),
        ),
        ("persona_domain_state", "last_outcome", outcomes.clone()),
        ("api_keys", "scopes", words(Scope::ALL, Scope::as_str)),
        ("jobs", "kind", words(JobKind::ALL, JobKind::as_str)),
        ("jobs", "state", words(JobState::ALL, JobState::as_str)),
        ("jobs", "origin", words(JobOrigin::ALL, JobOrigin::as_str)),
        ("requests", "outcome", outcomes.clone()),
        ("attempts", "engine", engines.clone()),
        ("attempts", "render", renders.clone()),
        ("attempts", "outcome", outcomes.clone()),
        ("attempts", "exit", exits.clone()),
        ("results", "outcome", outcomes.clone()),
        (
            "artifacts",
            "kind",
            words(ArtifactKind::ALL, ArtifactKind::as_str),
        ),
        (
            "artifacts",
            "encoding",
            words(ArtifactEncoding::ALL, ArtifactEncoding::as_str),
        ),
        (
            "job_items",
            "state",
            words(JobItemState::ALL, JobItemState::as_str),
        ),
        ("job_items", "outcome", outcomes),
        (
            "crawl_frontier",
            "state",
            words(FrontierState::ALL, FrontierState::as_str),
        ),
        (
            "crawl_frontier",
            "source",
            words(FrontierSource::ALL, FrontierSource::as_str),
        ),
        (
            "webhook_deliveries",
            "event",
            words(WebhookEvent::ALL, WebhookEvent::as_str),
        ),
        (
            "webhook_deliveries",
            "state",
            words(DeliveryState::ALL, DeliveryState::as_str),
        ),
        (
            "http_cookies",
            "same_site",
            words(CookieSameSite::ALL, CookieSameSite::as_str),
        ),
        (
            "domain_breakers",
            "state",
            words(BreakerState::ALL, BreakerState::as_str),
        ),
        ("bandwidth_usage", "egress", exits),
        (
            "audit_events",
            "actor",
            actors.iter().map(|actor| actor.kind()).collect(),
        ),
        (
            "audit_events",
            "outcome",
            words(AuditOutcome::ALL, AuditOutcome::as_str),
        ),
        (
            "health_events",
            "subject_kind",
            words(SubjectKind::ALL, SubjectKind::as_str),
        ),
        (
            "health_events",
            "severity",
            severities.iter().map(|severity| severity.as_str()).collect(),
        ),
        ("selftest_runs", "engine", engines),
        ("selftest_runs", "render", renders),
    ];
    for (table, column, code) in columns {
        let wrote: BTreeSet<String> = code.iter().map(|&word| word.to_owned()).collect();
        let read = checked_words(store, table, column).await;
        report.back(17, &format!("CHECK of {table}.{column}"), wrote, read);
    }

    for (n, tried) in &report.tried {
        let failed = report.failed.iter().filter(|(of, _)| of == n).count();
        if failed == 0 {
            println!("ok {n} {tried} words written and read back");
        } else {
            println!("not ok {n} {failed} failed of {tried} tried (lines above)");
        }
    }
    assert!(report.failed.is_empty(), "{:#?}", report.failed);
}
