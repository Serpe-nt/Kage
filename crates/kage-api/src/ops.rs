//! What an operator's tools ask: liveness, readiness, metrics and the
//! OpenAPI document (spec §16.1, §20).
//!
//! `/healthz`, `/readyz` and `/openapi.json` take no key: a container's
//! health check and a load balancer have none, and none of the three says
//! anything about the pool. `/metrics` on the API takes a key with the
//! `admin` scope; the listener of `server.metrics_bind`, when one is
//! configured, serves it without a key to a Prometheus on the same private
//! network.

use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::http::header::{CONTENT_TYPE, HeaderValue};
use axum::response::{IntoResponse, Response};
use kage_browser::BrowserError;
use kage_browser::contract::{CONTRACT_VERSION, HealthResponse};
use kage_core::domain::{Engine, PersonaState, Render, Scope};
use serde::Serialize;
use utoipa::ToSchema;

use crate::auth::Caller;
use crate::error::{ApiError, ApiResult, Problem};
use crate::fetch::request::EngineField;
use crate::metrics::{PROMETHEUS_TEXT, gauge_family, merge};
use crate::state::{ApiState, EngineParts};

/// How long an answer about readiness is reused: a probe that asks every
/// second does not ask the database and the sidecars every second.
const READINESS_TTL: Duration = Duration::from_secs(2);

/// How long a scrape waits for the series read from the database: a
/// database that does not answer (a cut) leaves them out of the scrape and
/// holds up none of the others (QA round four lock-03).
const STORED_PATIENCE: Duration = Duration::from_secs(2);

/// How long a question about readiness takes at most, the database and the
/// sidecars together: whoever probes (a load balancer, a container's health
/// check) waits a few seconds, not `database.connect_timeout` three times.
const READINESS_PATIENCE: Duration = Duration::from_secs(3);

/// How long a sidecar may take to answer a metrics question.
const SIDECAR_PATIENCE: Duration = Duration::from_secs(3);

/// Whether the process can answer requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LivenessStatus {
    /// The process is up and answering requests.
    Ok,
}

/// Body of a liveness response.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
pub struct Liveness {
    /// Current liveness status.
    pub status: LivenessStatus,
}

/// Liveness probe: answers as long as the process is running. It checks no
/// dependency; readiness is a separate endpoint (spec §16.1).
#[utoipa::path(
    get,
    path = "/healthz",
    tag = "ops",
    operation_id = "healthz",
    responses((status = OK, description = "The process is alive.", body = Liveness))
)]
pub(crate) async fn healthz() -> Json<Liveness> {
    Json(Liveness {
        status: LivenessStatus::Ok,
    })
}

/// What readiness was found to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
pub(crate) struct Checks {
    /// The database answers.
    pub(crate) database: bool,
    /// At least one persona is ready (active, warmed up) behind a proxy
    /// that can carry traffic.
    pub(crate) persona: bool,
    /// At least one browser sidecar answers, and speaks the contract of
    /// this Kage. Also `false` under `egress.mode: proxies` while no proxy
    /// provider is configured and the pool is empty: Kage has nothing to
    /// fetch through then and asks no sidecar.
    pub(crate) sidecar: bool,
}

/// Whether Kage can fetch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReadyStatus {
    /// Every check passes.
    Ready,
    /// A check fails; `checks` says which.
    NotReady,
    /// The server is stopping and takes no new work.
    Stopping,
}

/// Body of a readiness response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub(crate) struct ReadyReport {
    /// Whether Kage can fetch.
    pub(crate) status: ReadyStatus,
    /// What was checked.
    pub(crate) checks: Checks,
    /// The sidecars that answer and speak another contract than this Kage: a
    /// container left behind at an upgrade, or one that is ahead. Kage asks
    /// nothing of such a sidecar and fetches nothing with it: build and
    /// start the one of this release. Empty when there is none.
    pub(crate) mismatched_sidecars: Vec<MismatchedSidecar>,
}

/// A sidecar that speaks another contract than Kage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub(crate) struct MismatchedSidecar {
    /// The engine it runs.
    pub(crate) engine: EngineField,
    /// The contract version it says it speaks.
    #[schema(example = "2.1.1")]
    pub(crate) sidecar_contract: String,
    /// The contract version this Kage speaks.
    #[schema(example = "2.0.0")]
    pub(crate) kage_contract: String,
}

/// An answer about readiness and when it was found.
#[derive(Debug, Clone)]
pub(crate) struct Readiness {
    checks: Checks,
    mismatched_sidecars: Vec<MismatchedSidecar>,
    at: Instant,
}

/// Looks at everything at once, and no longer than [`READINESS_PATIENCE`]:
/// what has not answered by then does not (F616).
async fn check(state: &ApiState) -> Readiness {
    let until = tokio::time::Instant::now() + READINESS_PATIENCE;
    let engine = state.engine();
    let stored = async {
        let answers = tokio::time::timeout_at(until, sqlx_ping(state)).await;
        let database = answers.unwrap_or(false);
        let persona = match engine {
            Some(engine) if database => {
                let ready = tokio::time::timeout_at(until, persona_ready(state, engine)).await;
                ready.unwrap_or(false)
            }
            _ => false,
        };
        (database, persona)
    };
    let ((database, persona), chromium, firefox) = tokio::join!(
        stored,
        sidecar_health(engine, Engine::Chromium, until),
        sidecar_health(engine, Engine::Firefox, until),
    );
    let mut sidecar = false;
    let mut mismatched_sidecars = Vec::new();
    for (engine, answer) in [
        (EngineField::Chromium, chromium),
        (EngineField::Firefox, firefox),
    ] {
        match answer {
            Some(Ok(_)) => sidecar = true,
            Some(Err(BrowserError::OtherContract { sidecar })) => {
                mismatched_sidecars.push(MismatchedSidecar {
                    engine,
                    sidecar_contract: sidecar,
                    kage_contract: CONTRACT_VERSION.to_owned(),
                });
            }
            Some(Err(_)) | None => {}
        }
    }
    Readiness {
        checks: Checks {
            database,
            persona,
            sidecar,
        },
        mismatched_sidecars,
        at: Instant::now(),
    }
}

/// What the sidecar of an engine says of itself, when it says it by `until`.
async fn sidecar_health(
    engine: Option<&EngineParts>,
    of: Engine,
    until: tokio::time::Instant,
) -> Option<Result<HealthResponse, BrowserError>> {
    let sidecar = engine?.personas.sidecars().of(of);
    tokio::time::timeout_at(until, sidecar.health()).await.ok()
}

/// Whether a persona is ready behind a proxy that can carry traffic, one the
/// installation's `egress.mode` serves: no other fetches anything (F648).
async fn persona_ready(state: &ApiState, engine: &EngineParts) -> bool {
    let (Ok(personas), Ok(proxies)) = (
        state.store().personas().list_live().await,
        engine.pool.live().await,
    ) else {
        return false;
    };
    let mode = state.config().egress.mode;
    personas.iter().any(|persona| {
        persona.is_ready()
            && proxies.iter().any(|proxy| {
                proxy.id == persona.proxy_id && proxy.state.is_usable() && mode.serves(proxy)
            })
    })
}

/// Whether the database answers: the cheapest query that needs it.
async fn sqlx_ping(state: &ApiState) -> bool {
    state.store().migration_status().await.is_ok()
}

/// Readiness probe: the database answers, at least one persona is ready
/// behind a usable proxy, and at least one sidecar answers that speaks
/// Kage's own contract (spec §16.1). `503` otherwise, and from the moment
/// the server is told to stop. A sidecar that speaks another contract is
/// named in `mismatched_sidecars`; with the other engine's of this release
/// beside it, Kage is ready all the same.
#[utoipa::path(
    get,
    path = "/readyz",
    tag = "ops",
    operation_id = "readyz",
    responses(
        (status = 200, description = "Kage can fetch.", body = ReadyReport),
        (status = 503, description = "Kage cannot fetch now; `checks` says why.", body = ReadyReport),
    )
)]
pub(crate) async fn readyz(State(state): State<ApiState>) -> Response {
    let known = {
        let cached = state.0.readiness.lock().await;
        cached
            .clone()
            .filter(|readiness| readiness.at.elapsed() < READINESS_TTL)
    };
    let readiness = if let Some(readiness) = known {
        readiness
    } else {
        let found = check(&state).await;
        *state.0.readiness.lock().await = Some(found.clone());
        found
    };
    let checks = readiness.checks;
    let ready = checks.database && checks.persona && checks.sidecar;
    let (code, status) = if state.is_stopping() {
        (StatusCode::SERVICE_UNAVAILABLE, ReadyStatus::Stopping)
    } else if ready {
        (StatusCode::OK, ReadyStatus::Ready)
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, ReadyStatus::NotReady)
    };
    let report = ReadyReport {
        status,
        checks,
        mismatched_sidecars: readiness.mismatched_sidecars,
    };
    (code, Json(report)).into_response()
}

/// The gauges that are read from the store when a scrape arrives.
async fn stored_gauges(state: &ApiState) -> String {
    let Ok(personas) = state.store().personas().list(None).await else {
        return String::new();
    };
    let states = [
        PersonaState::Active,
        PersonaState::Cooling,
        PersonaState::Retired,
    ];
    let counts: Vec<(Vec<(&str, &str)>, f64)> = states
        .iter()
        .map(|state| {
            let count = personas
                .iter()
                .filter(|persona| persona.state == *state)
                .count();
            // A pool is tens of personas: the count is exact as a float.
            let count = u32::try_from(count).map_or(f64::MAX, f64::from);
            (vec![("state", state.as_str())], count)
        })
        .collect();
    let mut text = gauge_family("kage_persona_state", "Personas by state", &counts);

    let mut scores = Vec::new();
    for persona in personas.iter().filter(|persona| persona.is_live()) {
        if let Ok(Some(run)) = state
            .store()
            .selftest_runs()
            .latest(persona.id, Render::Browser)
            .await
            && let Some(score) = run.known_score()
        {
            scores.push((
                persona.id.to_string(),
                persona.engine.as_str(),
                f64::from(score),
            ));
        }
    }
    let samples: Vec<(Vec<(&str, &str)>, f64)> = scores
        .iter()
        .map(|(persona, engine, score)| {
            (
                vec![("persona", persona.as_str()), ("engine", *engine)],
                *score,
            )
        })
        .collect();
    text.push_str(&gauge_family(
        "kage_selftest_score",
        "Score of the latest browser self-test of each live persona; none when it read no page",
        &samples,
    ));
    text.push_str(&job_gauges(state).await);
    text.push_str(&breaker_gauges(state).await);
    text
}

/// `kage_breaker_open{domain}`, as the store has the breakers at this
/// moment (F126): 1 while a domain's pause runs, 0 for a breaker stored
/// open whose pause has run out and that waits for its trial. Read at the
/// scrape, it survives a restart and comes down when the pause ends, not
/// when some later request closes the breaker.
async fn breaker_gauges(state: &ApiState) -> String {
    let Ok(breakers) = state.store().domain_breakers().list_open().await else {
        return String::new();
    };
    let now = state.clock().now();
    // The domain label is bounded (L3): the domains past the bound share
    // `other`, which reads 1 while any of them is paused.
    let mut by_label: std::collections::BTreeMap<String, f64> = std::collections::BTreeMap::new();
    for breaker in &breakers {
        let paused = if breaker.is_open(now) { 1.0 } else { 0.0 };
        let label = kage_scheduler::metrics::domain_label(&breaker.domain);
        let value = by_label.entry(label).or_insert(0.0);
        *value = value.max(paused);
    }
    let samples: Vec<(Vec<(&str, &str)>, f64)> = by_label
        .iter()
        .map(|(label, paused)| (vec![("domain", label.as_str())], *paused))
        .collect();
    gauge_family(
        "kage_breaker_open",
        "1 while a domain is paused by its breaker",
        &samples,
    )
}

/// The queues of the job worker and of the webhook sender, as the store
/// has them at this moment (spec §20).
async fn job_gauges(state: &ApiState) -> String {
    // A count of rows is exact as a float far beyond what a store holds.
    #[allow(clippy::cast_precision_loss)]
    let float = |count: u64| count as f64;
    let mut text = String::new();
    if let Ok(counts) = state.store().jobs().counts().await {
        let samples: Vec<(Vec<(&str, &str)>, f64)> = counts
            .iter()
            .map(|count| {
                (
                    vec![
                        ("job_type", count.kind.as_str()),
                        ("state", count.state.as_str()),
                    ],
                    float(count.jobs),
                )
            })
            .collect();
        text.push_str(&gauge_family(
            "kage_jobs",
            "Jobs by type and state",
            &samples,
        ));
    }
    if let Ok((queued, running)) = state.store().job_items().backlog().await {
        text.push_str(&gauge_family(
            "kage_job_items",
            "Items of jobs that wait their turn, and items that are with the scheduler",
            &[
                (vec![("state", "queued")], float(queued)),
                (vec![("state", "running")], float(running)),
            ],
        ));
    }
    if let Ok((pending, _)) = state.store().webhooks().pending().await {
        text.push_str(&gauge_family(
            "kage_webhook_deliveries_pending",
            "Events of jobs that wait to be delivered to their webhook",
            &[(Vec::new(), float(pending))],
        ));
    }
    text
}

/// Everything `/metrics` serves, as one exposition; see [`crate::metrics`].
pub(crate) async fn render_metrics(state: &ApiState) -> String {
    let mut expositions = Vec::new();
    if let Some(handle) = state.metrics() {
        expositions.push(handle.render());
    }
    // What the database holds waits for it no longer than this: the
    // series the server keeps itself (its lock's among them) are served
    // whatever the database does (QA round four lock-03).
    if let Ok(stored) = tokio::time::timeout(STORED_PATIENCE, stored_gauges(state)).await {
        expositions.push(stored);
    }
    if let Some(engine) = state.engine() {
        let sidecars = engine.personas.sidecars();
        let (chromium, firefox) = tokio::join!(
            tokio::time::timeout(SIDECAR_PATIENCE, sidecars.of(Engine::Chromium).metrics()),
            tokio::time::timeout(SIDECAR_PATIENCE, sidecars.of(Engine::Firefox).metrics()),
        );
        // A sidecar that does not answer is missing from the scrape, which
        // is what its absence should look like.
        for answer in [chromium, firefox] {
            if let Ok(Ok(text)) = answer {
                expositions.push(text);
            }
        }
    }
    merge(&expositions)
}

fn prometheus(text: String) -> Response {
    let mut response = text.into_response();
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static(PROMETHEUS_TEXT));
    response
}

/// Prometheus metrics (spec §20): Kage's own series, the personas' states
/// and self-test scores, and the sidecars' series merged in.
#[utoipa::path(
    get,
    path = "/metrics",
    tag = "ops",
    operation_id = "metrics",
    responses(
        (status = 200, description = "The Prometheus text format.", body = String, content_type = "text/plain"),
        (status = 401, description = "No key, or not a valid one.", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The key lacks the `admin` scope.", body = Problem, content_type = "application/problem+json"),
    ),
    security(("api_key" = ["admin"]))
)]
pub(crate) async fn metrics(State(state): State<ApiState>, caller: Caller) -> ApiResult<Response> {
    caller.require(Scope::Admin)?;
    Ok(prometheus(render_metrics(&state).await))
}

/// `/metrics` of the listener of `server.metrics_bind`: no key, private
/// network only.
pub(crate) async fn metrics_unauthenticated(State(state): State<ApiState>) -> Response {
    prometheus(render_metrics(&state).await)
}

/// What nothing is served under is answered with.
pub(crate) async fn not_found() -> ApiError {
    ApiError::new(
        crate::error::ErrorCode::NotFound,
        "nothing is served under this path; /openapi.json lists what is",
    )
}

/// What a path is answered with for a method it does not take.
pub(crate) async fn method_not_allowed() -> ApiError {
    ApiError::new(
        crate::error::ErrorCode::MethodNotAllowed,
        "this path does not take this method; /openapi.json lists what it takes",
    )
}

#[cfg(test)]
mod tests {
    use axum::response::IntoResponse;
    use http_body_util::BodyExt;

    use super::{
        Checks, MismatchedSidecar, ReadyReport, ReadyStatus, healthz, method_not_allowed, not_found,
    };
    use crate::error::ErrorCode;
    use crate::fetch::request::EngineField;

    #[tokio::test]
    async fn liveness_says_ok_and_nothing_else() {
        let body = healthz().await.into_response().into_body();
        let bytes = body.collect().await.unwrap().to_bytes();

        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
            serde_json::json!({ "status": "ok" })
        );
    }

    #[test]
    fn a_readiness_report_names_every_check() {
        let report = ReadyReport {
            status: ReadyStatus::NotReady,
            checks: Checks {
                database: true,
                persona: false,
                sidecar: true,
            },
            mismatched_sidecars: vec![MismatchedSidecar {
                engine: EngineField::Firefox,
                sidecar_contract: "1.18.0".to_owned(),
                kage_contract: "2.0.0".to_owned(),
            }],
        };

        assert_eq!(
            serde_json::to_value(report).unwrap(),
            serde_json::json!({
                "status": "not_ready",
                "checks": { "database": true, "persona": false, "sidecar": true },
                "mismatched_sidecars": [{
                    "engine": "firefox",
                    "sidecar_contract": "1.18.0",
                    "kage_contract": "2.0.0",
                }],
            })
        );
    }

    #[tokio::test]
    async fn paths_and_methods_nobody_serves_are_problems() {
        assert_eq!(not_found().await.code(), ErrorCode::NotFound);
        assert_eq!(
            method_not_allowed().await.code(),
            ErrorCode::MethodNotAllowed
        );
    }
}
