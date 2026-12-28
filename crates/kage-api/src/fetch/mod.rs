//! `POST /v1/fetch`: one page, fetched while the caller waits (spec §16.3).
//!
//! 1. The request is checked ([`request::plan`]) and the SSRF guard looks
//!    at its URL, with a lookup from this host only when
//!    `security.resolve_on_host` is on.
//! 2. A session, when one is named, must be open, and its persona must be
//!    one the request and the domain's policy allow. A fetch never opens a
//!    session and never moves one: a persona that changed under an id
//!    would show a site one visitor changing address in the middle of a
//!    visit.
//! 3. What the request says about the cache and extraction
//!    is settled against the policy of its site ([`terms`]).
//! 4. The page counts against the key's daily budget, unless the response
//!    cache holds it: a page that is not fetched is no page of the budget.
//!    Then, too, the answer says when the key has begun more pages of the
//!    site today than its visitors read in a day ([`crate::advisory`]).
//! 5. The pipeline fetches, or answers from the cache. A block is a result
//!    (`200` with its outcome), not an error.
//! 6. A fetch that outlasts `scheduler.sync_wall_time` runs on as a job:
//!    the answer is `202` with the request's id, under which the result
//!    will be found, and the id of the job that carries it on. From then
//!    on it waits where a job waits and survives a stop of the server.

pub(crate) mod request;
pub(crate) mod result;
pub(crate) mod terms;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::http::header::{HeaderValue, LOCATION, RETRY_AFTER};
use axum::response::{IntoResponse, Response};
use jiff::Timestamp;
use kage_browser::contract::FlowAction;
use kage_core::config::EnginesConfig;
use kage_core::domain::{Level, Persona, Scope, Session, SessionId};
use kage_core::policy::{EffectivePolicy, PolicySet};
use kage_persona::identity::at_level_one;
use kage_persona::sessions::{Pinned, Sessions};
use kage_scheduler::{
    Beside, SESSION_ENDED, SESSION_PERSONA_CONFLICT, SchedulerError, Synchronous,
};

use self::request::{FetchRequest, Planned, kept_spec, plan, url_refused};
use self::result::{
    FetchAccepted, FetchResult, Viewer, bodies_of_report, from_report, from_stored,
};
use self::terms::{CacheUse, settle};
use crate::advisory::{Advisory, Counting, Horizon, Readers, Volumes, before_on, site_of};
use crate::auth::Caller;
use crate::error::{ApiError, ApiResult, ErrorCode, Problem};
use crate::extract::Body;
use crate::resolve::guard;
use crate::state::{ApiState, EngineParts};
use crate::tally::UnderWay;

/// How long a client that got a `202` is told to wait before it asks for
/// the result.
const POLL_AFTER_SECONDS: u64 = 5;

/// What a session's persona fails, when it is not one a request may use.
pub(crate) fn conflict_of(
    persona: &Persona,
    planned: &Planned,
    policy: &EffectivePolicy,
    engines: &EnginesConfig,
) -> Option<&'static str> {
    if !planned.countries.is_empty()
        && !persona
            .country
            .is_some_and(|country| planned.countries.contains(&country))
    {
        return Some("request.persona.countries");
    }
    // Level 1 by a persona that has none, though it were moved to the
    // browser its engine runs (ADR 0024).
    let no_client =
        planned.order.level == Level::Emulated && !at_level_one(persona, engines).is_on();
    if !planned.engines.is_empty() && !planned.engines.contains(&persona.engine) {
        // The caller may accept this engine, whose http client cannot send
        // the request.
        let accepts = planned.narrowed.as_ref().is_some_and(|narrowed| {
            narrowed.accepted.is_empty() || narrowed.accepted.contains(&persona.engine)
        });
        return Some(if accepts {
            "level"
        } else {
            "request.persona.engines"
        });
    }
    if !policy.allows_engine(persona.engine) {
        return Some("policy.engines");
    }
    if !policy.allows_country(persona.country) {
        return Some("policy.countries");
    }
    if no_client {
        return Some("level");
    }
    None
}

/// The constraint a session's persona fails whose address the domain's
/// site knows as a plain exit (spec §25, F74).
pub(crate) const FORMER_EXIT: &str = "egress.plain_exit";

/// The constraint a session's persona fails as the scout of a site the
/// session or the request reaches (its page, or a `goto` of its flow).
pub(crate) const SCOUT: &str = "site.scout";

/// The constraint a session's persona fails at the sites a request reaches,
/// if any. [`SCOUT`]: the scout reads none of the site's pages, and its
/// address may be the site's level 0 exit, which never reads it as a
/// person (spec §14, §25; QA round four's pool0-04). [`FORMER_EXIT`] for
/// one whose address was that exit before (F74). The scheduler's
/// failure as it is, for the caller to tell a stop, a database out of reach
/// and its own fault apart (review of #98).
pub(crate) async fn scout_conflict(
    engine: &EngineParts,
    persona: &Persona,
    planned: &Planned,
) -> Result<Option<&'static str>, SchedulerError> {
    conflict_at(engine, persona, &reached_by(planned)).await
}

/// The pages a request names: its own, and the `goto` steps of its flow.
fn reached_by(planned: &Planned) -> Vec<url::Url> {
    std::iter::once(planned.order.url.clone())
        .chain(gotos_of(planned))
        .collect()
}

/// [`scout_conflict`] of the pages at `urls`.
async fn conflict_at(
    engine: &EngineParts,
    persona: &Persona,
    urls: &[url::Url],
) -> Result<Option<&'static str>, SchedulerError> {
    for url in urls {
        let scout = engine.pipeline.scout_at(url).await?;
        if scout == Some(persona.id) {
            return Ok(Some(SCOUT));
        }
        let former = engine.pipeline.former_exits_at(url).await?;
        if former.contains(&persona.id) {
            return Ok(Some(FORMER_EXIT));
        }
    }
    Ok(None)
}

/// The pages the `goto` steps of a request's flow load, the first included;
/// none for a request without one.
pub(crate) fn gotos_of(planned: &Planned) -> impl Iterator<Item = url::Url> + '_ {
    planned
        .order
        .flow
        .iter()
        .flat_map(|flow| &flow.actions)
        .filter_map(|action| match action {
            FlowAction::Goto { url, .. } => url::Url::parse(url).ok(),
            _ => None,
        })
}

/// The refusal of a request that names a session that is not open.
fn not_open(session: &SessionId) -> ApiError {
    ApiError::new(
        ErrorCode::SessionNotFound,
        "the key has no open session with this id: it was never opened, or it ended. A \
         fetch opens none; POST /v1/sessions does, and says when the persona behind an id \
         is a new one",
    )
    .with("session_id", session.as_str())
}

/// The persona of the session a request names.
pub(crate) async fn pinned(
    state: &ApiState,
    engine: &EngineParts,
    caller: &Caller,
    session: &SessionId,
    planned: &Planned,
) -> ApiResult<Pinned> {
    caller.require(Scope::Sessions)?;
    let found = engine
        .personas
        .sessions()
        .resolve(caller.key.id, session)
        .await
        .map_err(|error| ApiError::store_before_asking(&error))?;
    let Some(found) = found else {
        return Err(not_open(session));
    };
    let host = planned.order.url.host_str().unwrap_or_default();
    let policy = state.policies().current().domains.resolve(host);
    let engines = &state.config().engines;
    let constraint = match conflict_of(&found.persona, planned, &policy, engines) {
        Some(constraint) => Some(constraint),
        None => scout_conflict(engine, &found.persona, planned)
            .await
            .map_err(|error| failed_before_asking(&error))?,
    };
    if let Some(constraint) = constraint {
        let viewer = Viewer {
            key: caller.key.id,
            admin: caller.has(Scope::Admin),
            handles: state.handles(),
        };
        return Err(excluded(session, &found.persona, constraint, &viewer));
    }
    Ok(found)
}

/// Keeps the session of a fetch in use while the fetch runs, and begins its
/// idle time anew at the end of it (F713). What cannot be written then is no
/// failure of the fetch.
fn in_use(sessions: Sessions, session: Session) -> Beside {
    let (at_end, ended) = (sessions.clone(), session.clone());
    Beside {
        during: Box::pin(async move { sessions.keep(&session).await }),
        at_end: Box::pin(async move {
            if let Err(error) = at_end.used(&ended).await {
                tracing::warn!(session = %ended.id, %error, "the end of a session's fetch could not be recorded as its use");
            }
        }),
    }
}

/// `409 session_persona_conflict`: the persona of `session` fails
/// `constraint`, and nothing was fetched.
fn excluded(
    session: &SessionId,
    persona: &Persona,
    constraint: &str,
    viewer: &Viewer<'_>,
) -> ApiError {
    let way_out = if constraint == SCOUT {
        "open another session for the site (POST /v1/sessions with its domain), which is \
         never pinned to its scout"
    } else if constraint == FORMER_EXIT {
        "open another session for the site (POST /v1/sessions with its domain), which is \
         never pinned to a persona whose address the site knows as a plain exit"
    } else {
        "drop the constraint, or open another session"
    };
    ApiError::new(
        ErrorCode::SessionPersonaConflict,
        format!(
            "the session's persona does not satisfy {constraint}; nothing was fetched. A \
             session never moves to another persona: {way_out}"
        ),
    )
    .with("session_id", session.as_str())
    .with("constraint", constraint)
    .with("engine", persona.engine.as_str())
    .with(
        "country",
        persona.country.map(|country| country.to_string()),
    )
    .with("persona", viewer.name(persona.id))
}

/// What a failure of the pipeline itself is answered with. A fetch that
/// could not get its page is not one of these: it has a result.
fn failed(error: &SchedulerError) -> ApiError {
    match error {
        SchedulerError::Pacing(pacing) => {
            ApiError::new(ErrorCode::InvalidPacing, pacing.to_string()).with("field", "pacing")
        }
        SchedulerError::NoHost(_) => {
            ApiError::new(ErrorCode::InvalidUrl, "the URL has no host").with("field", "url")
        }
        SchedulerError::ShuttingDown => ApiError::new(
            ErrorCode::Unavailable,
            "the server is stopping; the request was not fetched",
        ),
        SchedulerError::NothingAsked(met) => failed_before_asking(met),
        other => ApiError::internal(other),
    }
}

/// What a failure of the pipeline before anything was asked of the site
/// (a scout looked up, the cache asked) is answered with: as
/// [`failed`], but a database out of reach is `unavailable`, since nothing
/// is wrong with the request and nothing was fetched, so sending it again
/// later fetches the page once (QA round four lock-01, review of #98). A
/// failure of a fetch under way stays `internal`: the site may have been
/// asked already, unless the pipeline says that nothing was
/// ([`SchedulerError::NothingAsked`], F683).
pub(crate) fn failed_before_asking(error: &SchedulerError) -> ApiError {
    if error.is_store_unreachable() {
        ApiError::new(
            ErrorCode::Unavailable,
            "the database cannot be reached now; nothing was asked of the site",
        )
    } else {
        failed(error)
    }
}

/// What the caller should know of the page's volume on its site:
/// nothing but when the visitors in force have more than a day's pages of
/// the key there with it. The page counts as one under way until the
/// returned guard is dropped. A plain client (level 0) reads as nobody.
async fn begin(
    state: &ApiState,
    policies: &PolicySet,
    caller: &Caller,
    planned: &Planned,
    pinned: Option<&Pinned>,
) -> (Vec<Advisory>, Option<UnderWay>) {
    let url = &planned.order.url;
    let Some(site) = site_of(url).filter(|_| planned.level != Level::Plain) else {
        return (Vec::new(), None);
    };
    let counting = pinned.map_or(Counting::Key, Counting::Session);
    let before = before_on(state, caller.key.id, std::slice::from_ref(&site), counting).await;
    let mut volumes = Volumes::new(state.config(), policies);
    volumes.ask(url, 1, planned.order.pacing.as_ref());
    let now = state.clock().now();
    let (readers, horizons) = match pinned {
        Some(pinned) => (Readers::One, vec![session_end(state, pinned, now)]),
        None => (Readers::SitesOwn, Vec::new()),
    };
    let advisories = Vec::from_iter(volumes.advisory(
        readers,
        |site| before.get(site).copied().unwrap_or_default(),
        &horizons,
    ));
    let persona = pinned.map(|pinned| pinned.persona.id);
    let under_way = state
        .limits()
        .tally()
        .under_way(caller.key.id, &site, persona, now);
    (advisories, Some(under_way))
}

/// When a session reads no more at the latest, as an advisory counts it:
/// `sessions.max_lifetime` after it was opened.
pub(crate) fn session_end(state: &ApiState, pinned: &Pinned, now: Timestamp) -> Horizon {
    let last = kage_core::duration::after(
        pinned.session.created_at,
        state.config().sessions.max_lifetime.get(),
    );
    Horizon::session(now, last, &pinned.persona.timezone)
}

/// Fetch one page.
///
/// The answer is `200` with the result whenever a fetch was made, whatever
/// the site did: a block is `outcome`, with `block` saying who and how. A
/// request that cannot be made as asked is a problem document with a
/// stable `code`. How much is asked of a site is the caller's to decide:
/// past what its visitors read there in a day the answer says so in
/// `advisories`, and the page is fetched all the same. A fetch that takes longer than the server's wall time
/// (180 s unless configured) is answered `202` and carried on as a job
/// (`job_id`); `GET /v1/results/{id}` has its result when it ends, also
/// after a restart of the server.
#[utoipa::path(
    post,
    path = "/v1/fetch",
    tag = "fetch",
    operation_id = "fetch",
    request_body = FetchRequest,
    responses(
        (status = 200, description = "The fetch ended; `outcome` says how.", body = FetchResult),
        (status = 202, description = "The fetch outlasted the wall time and runs on.", body = FetchAccepted,
            headers(("Location" = String, description = "Where the result will be."),
                    ("Retry-After" = u64, description = "Seconds to wait before asking for it."))),
        (status = 400, description = "The body is not JSON.", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "No key, or not a valid one.", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The key lacks the `fetch` scope, or `sessions` for `session_id`.", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "`session_not_found`.", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`session_persona_conflict`.", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "The request cannot be made as asked; `code` says why.", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "A limit of the key or of the API; `Retry-After` says when. `jobs_limited`: the key has as many fetches carried on as jobs open as it may have (`jobs.max_open_carried_per_key`), with `open_carried` and `max_open_carried`; counted when a fetch is accepted, so with fetches still within `scheduler.sync_wall_time` the key may hold up to `max_open_carried_per_key + max_concurrent - 1` (23 with the defaults).", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "Nothing was fetched, and the same request may be sent again later: no proxy pool, the server stops, or the database could not be reached before the site was asked (`unavailable`).", body = Problem, content_type = "application/problem+json"),
    ),
    security(("api_key" = ["fetch"]))
)]
// One request from its checks to its answer, in the order of the module's
// steps.
#[allow(clippy::too_many_lines)]
pub(crate) async fn fetch(
    State(state): State<ApiState>,
    caller: Caller,
    Body(request): Body<FetchRequest>,
) -> ApiResult<Response> {
    caller.require(Scope::Fetch)?;
    let Some(engine) = state.engine() else {
        return Err(ApiError::new(
            ErrorCode::Unavailable,
            "nothing can be fetched: no proxy pool is configured, and Kage connects to a target \
             from the host's own address only under egress.mode: direct",
        ));
    };
    // A fetch that arrives once the server stops is not served: it is a
    // `503` the caller may send elsewhere, as a job is, never a stored
    // `provider_error` that costs a page of the budget (QA round three
    // api-06). One that came before waits as documented.
    if state.is_stopping() {
        return Err(ApiError::new(
            ErrorCode::Unavailable,
            "the server is stopping: no fetch is accepted",
        ));
    }
    let policies = state.policies().current();
    let mut planned = plan(&request, &policies.pacing)?;
    settle(
        &mut planned,
        &request,
        state.config(),
        &policies,
        caller.key.id,
        CacheUse::ReadAndFill,
    )?;
    guard(&planned.order.url, &state.config().ssrf(), state.resolver())
        .await
        .map_err(|denial| url_refused(&denial))?;

    let session = planned.session.clone();
    let mut found = None;
    if let Some(session) = &session {
        let pinned = pinned(&state, engine, &caller, session, &planned).await?;
        planned.order.pin = Some(pinned.persona.id);
        found = Some(pinned);
    }

    // A page the cache holds is no visit and no page of the budget.
    let held = engine
        .pipeline
        .has_cached(&planned.order)
        .await
        .map_err(|error| failed_before_asking(&error))?;
    let mut advisories = Vec::new();
    // The page counts as one of the key's under way on its site until the
    // answer is made.
    let mut _under_way = None;
    let mut counted = None;
    if !held {
        // A key's fetches carried on as jobs are bounded where a fetch is
        // accepted (QA round four, api-05; L2).
        crate::jobs::within_carried_limit(&state, &caller).await?;
        let store = state.store().clone();
        let key = caller.key.id;
        let now = state.clock().now();
        state
            .limits()
            .spend_page(&caller.key, now, async move |since| {
                store
                    .requests()
                    .count_for_key_since(key, since)
                    .await
                    .map_err(|error| ApiError::store_before_asking(&error))
            })
            .await
            .inspect_err(|error| {
                // A limit of the key, counted as the layer of the key
                // counts its others (QA round three api-05).
                if error.code() == ErrorCode::BudgetExhausted {
                    crate::metrics::refusal(error.code().as_str());
                }
            })?;
        counted = Some(now);
        (advisories, _under_way) =
            begin(&state, &policies, &caller, &planned, found.as_ref()).await;
    }

    // A plain client's requests are nobody's day.
    let counts_on =
        Vec::from_iter(site_of(&planned.order.url).filter(|_| planned.level != Level::Plain));
    let reached = reached_by(&planned);
    let mut order = planned.order;
    order.api_key = Some(caller.key.id);
    // The request as it was accepted, for the record. It holds no secret:
    // the value of a caller's own credential (level 0) is not kept.
    order.spec = kept_spec(&request).map_err(|error| ApiError::internal(&error))?;
    let spec = order.spec.clone();
    let site = order
        .url
        .host_str()
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();

    let viewer = Viewer {
        key: caller.key.id,
        admin: caller.has(Scope::Admin),
        handles: state.handles(),
    };
    let beside = found
        .as_ref()
        .map(|found| in_use(engine.personas.sessions(), found.session.clone()));
    match engine
        .pipeline
        .fetch_sync_as(caller.request, order, beside)
        .await
        .map_err(|error| {
            let answer = failed(&error);
            // Its task is over: nobody else ends the request it was accepted
            // as (F606).
            if answer.code() == ErrorCode::Internal {
                tokio::spawn(crate::results::end_failed(state.clone(), caller.request));
            }
            // Nothing was asked: no page of the budget (F683).
            if let Some(at) = counted.filter(|_| answer.code() == ErrorCode::Unavailable) {
                state.limits().give_page_back(caller.key.id, at);
            }
            answer
        })? {
        Synchronous::Finished(report) => {
            // An equal request under way answered it after all: no visit of
            // its own, and no page of the budget (F660).
            if let Some(at) = counted.filter(|_| report.cached.is_some()) {
                state.limits().give_page_back(caller.key.id, at);
            }
            // The session's persona became the site's scout while the
            // fetch waited for its turn (F264): refused as it is when it
            // is the scout from the start.
            if report.reason.as_deref() == Some(SESSION_PERSONA_CONFLICT)
                && let (Some(session), Some(found)) = (&session, &found)
            {
                // Or a redirect led it to a site that knows its address as
                // a plain exit (F74): the one its last attempt stopped at.
                let led_to = report
                    .attempts
                    .last()
                    .and_then(|attempt| attempt.final_url.as_deref())
                    .and_then(|url| url::Url::parse(url).ok());
                let constraint = match led_to {
                    Some(url) => engine
                        .pipeline
                        .former_exits_at(&url)
                        .await
                        .map_err(|error| failed(&error))?
                        .contains(&found.persona.id)
                        .then_some(FORMER_EXIT),
                    // Nothing was asked: it is the request's own sites.
                    None => conflict_at(engine, &found.persona, &reached)
                        .await
                        .map_err(|error| failed(&error))?,
                }
                .unwrap_or(SCOUT);
                return Err(excluded(session, &found.persona, constraint, &viewer));
            }
            // Its persona was retired while the fetch waited for its turn,
            // which ended the session (F711): refused as a fetch that comes
            // after that.
            if report.reason.as_deref() == Some(SESSION_ENDED)
                && let Some(session) = &session
            {
                return Err(not_open(session));
            }
            let session = session.as_ref().map(SessionId::as_str);
            // Served from the cache: the stored result of the visit that
            // filled it, with the bodies it kept.
            let result = if let Some(record) = report.cached.as_deref() {
                let bodies = crate::results::bodies(&state, record, &planned.include)
                    .await
                    .map_err(|error| ApiError::internal(&error))?;
                from_stored(
                    (record, Some(planned.level)),
                    &[],
                    bodies,
                    &planned.include,
                    session,
                    &viewer,
                )
            } else {
                // Its attempts are the key's requests to the site's daily
                // caps: what the next advisory on it goes by.
                state
                    .limits()
                    .tally()
                    .attempts(caller.key.id, &counts_on, &report.attempts);
                let (report, bodies) = bodies_of_report(report).await;
                FetchResult {
                    advisories,
                    ..from_report(
                        &report,
                        bodies,
                        planned.level,
                        &planned.include,
                        session,
                        &viewer,
                    )
                }
            };
            Ok(Json(result).into_response())
        }
        Synchronous::Overflowed(running) => {
            // It is a job's from here on: it waits where a job waits, and
            // is taken up again after a stop of the server.
            let request = running.request;
            // Carrying it on is the server's work, not the caller's: a
            // client that hangs up while the job is written must not cut
            // that in half (a job leased to nobody's task, whose worker
            // begins the same request again later) or before it (a
            // request that never ends). Detached, it is written whole
            // either way (QA round three's flows-03).
            let carrying = {
                let (state, key) = (state.clone(), std::sync::Arc::clone(&caller.key));
                tokio::spawn(async move {
                    let on = (site, counts_on);
                    let carried =
                        crate::jobs::worker::carry_on(&state, &key, running, spec, on).await;
                    // Logged here: once the client hung up, nobody reads
                    // what the task came to.
                    if let Err(error) = &carried {
                        tracing::error!(
                            %request,
                            %error,
                            "a fetch that outlasted its wall time could not be carried on as a job"
                        );
                    }
                    carried
                })
            };
            let job = carrying
                .await
                .map_err(|error| ApiError::internal(&error))?
                .map_err(|error| ApiError::internal(&error))?;
            let accepted = FetchAccepted {
                advisories,
                ..FetchAccepted::carried(request, job)
            };
            let mut response = (StatusCode::ACCEPTED, Json(&accepted)).into_response();
            if let Ok(location) = HeaderValue::from_str(&accepted.result) {
                response.headers_mut().insert(LOCATION, location);
            }
            response
                .headers_mut()
                .insert(RETRY_AFTER, HeaderValue::from(POLL_AFTER_SECONDS));
            Ok(response)
        }
    }
}

#[cfg(test)]
mod tests {
    use kage_core::config::EnginesConfig;
    use kage_core::domain::Engine;
    use kage_core::pacing::PacingProfiles;
    use kage_core::policy::DomainPolicies;
    use kage_scheduler::SchedulerError;
    use serde_json::json;

    use super::request::{FetchRequest, plan};
    use super::{conflict_of, failed, failed_before_asking};
    use crate::error::ErrorCode;
    use crate::test_support::persona;

    const HUMAN: &str = "
human:
  gap_ms: { dist: lognormal, median: 4500, p95: 15000, min: 1500 }
  burst_pages: { min: 4, max: 14 }
  burst_break_ms: { dist: lognormal, median: 60000, p95: 240000 }
  daily_cap_per_persona_per_domain: 300
  domain_concurrency: 3
  domain_rpm: 20
";

    /// A request at level 3 unless the body names another.
    fn planned(mut body: serde_json::Value) -> super::Planned {
        if body.get("level").is_none() {
            body["level"] = json!(3);
        }
        let request: FetchRequest = serde_json::from_value(body).unwrap();
        plan(&request, &PacingProfiles::from_yaml(HUMAN).unwrap()).unwrap()
    }

    #[test]
    fn a_sessions_persona_must_be_one_the_request_and_the_policy_allow() {
        // A chromium persona on linux in Germany, without an http profile.
        let german = persona(Engine::Chromium, 155);
        let mut now = EnginesConfig::default();
        now.chromium.browser_major = Some(155);
        now.firefox.browser_major = Some(156);
        let open = DomainPolicies::default().resolve("example.org");
        let url = "https://example.org/";

        // Nothing asked: it fits; hints it satisfies: it fits.
        assert_eq!(
            conflict_of(&german, &planned(json!({ "url": url })), &open, &now),
            None
        );
        assert_eq!(
            conflict_of(
                &german,
                &planned(json!({
                    "url": url,
                    "persona": { "countries": ["AT", "DE"], "engines": ["chromium"] },
                })),
                &open,
                &now
            ),
            None
        );
        // What the request asks for and the persona is not.
        assert_eq!(
            conflict_of(
                &german,
                &planned(json!({ "url": url, "persona": { "countries": ["FR"] } })),
                &open,
                &now
            ),
            Some("request.persona.countries")
        );
        assert_eq!(
            conflict_of(
                &german,
                &planned(json!({ "url": url, "persona": { "engines": ["firefox"] } })),
                &open,
                &now
            ),
            Some("request.persona.engines")
        );
        // What the domain's policy excludes.
        let firefox_only = DomainPolicies::from_yaml("defaults:\n  engines: [firefox]\n")
            .unwrap()
            .resolve("example.org");
        assert_eq!(
            conflict_of(
                &german,
                &planned(json!({ "url": url })),
                &firefox_only,
                &now
            ),
            Some("policy.engines")
        );
        let french = DomainPolicies::from_yaml("defaults:\n  countries: [FR]\n")
            .unwrap()
            .resolve("example.org");
        assert_eq!(
            conflict_of(&german, &planned(json!({ "url": url })), &french, &now),
            Some("policy.countries")
        );
        // A browser-only persona cannot fetch at level 1.
        assert_eq!(
            conflict_of(
                &german,
                &planned(json!({ "url": url, "level": 1 })),
                &open,
                &now
            ),
            Some("level")
        );
        for level in [2, 3] {
            let at = planned(json!({ "url": url, "level": level }));
            assert_eq!(conflict_of(&german, &at, &open, &now), None, "{level}");
        }
        // One of an older Firefox can: it is moved first (ADR 0024). One of a
        // newer Firefox than the engine runs cannot.
        let at = planned(json!({ "url": url, "level": 1 }));
        for (major, told) in [(152, None), (156, None), (157, Some("level"))] {
            let firefox = persona(Engine::Firefox, major);
            assert_eq!(conflict_of(&firefox, &at, &open, &now), told, "{major}");
        }
        // One with an http client, which cannot send this request: the
        // request names no engine, so none is what it fails. Where it does,
        // that is.
        let sends_less = persona(Engine::Chromium, 149);
        now.chromium.browser_major = Some(149);
        let ajax = |engines: serde_json::Value| {
            planned(json!({
                "url": url, "level": 1, "request_kind": "fetch",
                "headers": { "Referer": url, "X-Requested-With": "XMLHttpRequest" },
                "persona": { "engines": engines },
            }))
        };
        for (engines, told) in [
            (json!([]), "level"),
            (json!(["firefox", "chromium"]), "level"),
            (json!(["firefox"]), "request.persona.engines"),
        ] {
            assert_eq!(
                conflict_of(&sends_less, &ajax(engines.clone()), &open, &now),
                Some(told),
                "{engines}"
            );
        }
    }

    #[test]
    fn a_failure_of_the_pipeline_is_told_without_its_cause() {
        assert_eq!(
            failed(&SchedulerError::NoHost("data:x".to_owned())).code(),
            ErrorCode::InvalidUrl
        );
        assert_eq!(
            failed(&SchedulerError::ShuttingDown).code(),
            ErrorCode::Unavailable
        );
        // api-08: a panic is Kage's own fault, not a stop.
        let panicked = failed(&SchedulerError::Panicked("overflowed".to_owned()));
        assert_eq!(panicked.code(), ErrorCode::Internal);
        assert!(
            !panicked.detail().contains("overflowed"),
            "{}",
            panicked.detail()
        );
        // Review of #98: a database out of reach before the site was asked
        // is no fault of the request, and nothing was fetched: sending it
        // again fetches the page once. During a fetch, the site may have
        // been asked already: Kage's own fault, never "send it again". One
        // the database refused for what it is stays Kage's own.
        let cut = || kage_store::StoreError::Unreachable(std::time::Duration::from_secs(3));
        let before = failed_before_asking(&SchedulerError::Store(cut()));
        assert_eq!(before.code(), ErrorCode::Unavailable);
        assert!(
            before.detail().contains("nothing was asked of the site"),
            "{}",
            before.detail()
        );
        assert_eq!(
            failed(&SchedulerError::Store(cut())).code(),
            ErrorCode::Internal
        );
        assert_eq!(
            failed_before_asking(&SchedulerError::Store(kage_store::StoreError::Unnamed)).code(),
            ErrorCode::Internal
        );
        assert_eq!(
            failed_before_asking(&SchedulerError::ShuttingDown).code(),
            ErrorCode::Unavailable
        );
        // F683: a fetch that was handed over, and nothing asked for it yet.
        let met = Box::new(SchedulerError::Store(cut()));
        assert_eq!(
            failed(&SchedulerError::NothingAsked(met)).code(),
            ErrorCode::Unavailable
        );
    }
}
