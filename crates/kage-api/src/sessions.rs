//! Sessions (spec §5, §16.3): handles that pin a key's requests to one
//! persona.
//!
//! A session is opened here and nowhere else. `POST /v1/sessions` answers
//! `201` when the session is new and `200` when the id names one that is
//! open, so a caller always knows when the persona behind an id is a new
//! one: a session that ended (ten idle minutes, six hours in all, or its
//! persona retired or of the other `egress.mode`) is not reopened by a fetch
//! that still names it.
//!
//! A session never moves. Hints (`persona.countries`, `persona.engines`)
//! and a `domain` whose policy must allow the persona decide which persona
//! a *new* session is pinned to; against an open session they are
//! conditions, and one the persona fails is `session_persona_conflict`.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use jiff::Timestamp;
use kage_core::domain::{CountryCode, Engine, Persona, Scope, Session, SessionId};
use kage_core::ids::PersonaId;
use kage_core::policy::{EffectivePolicy, normalize_host};
use kage_persona::{Opening, SessionError};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::auth::Caller;
use crate::error::{ApiError, ApiResult, ErrorCode, Problem};
use crate::extract::Body;
use crate::fetch::request::PersonaHints;
use crate::fetch::result::{PersonaView, Viewer};
use crate::state::{ApiState, EngineParts};
use crate::stored;

/// What a new session is to be.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SessionRequest {
    /// The id: 1 to 64 characters of `[A-Za-z0-9_.-]`, unique for this
    /// key. Left out: the server makes one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(
        max_length = 64,
        pattern = "^[A-Za-z0-9_.-]{1,64}$",
        example = "proj-a-42"
    )]
    pub(crate) id: Option<String>,
    /// Which personas the session may be pinned to. Here both lists are
    /// conditions: the persona is in one of the countries and on one of
    /// the engines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) persona: Option<PersonaHints>,
    /// A host the session is for: the persona is one its policy allows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(example = "example.org")]
    pub(crate) domain: Option<String>,
}

/// A session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub(crate) struct SessionView {
    /// The id; `session_id` of a fetch.
    pub(crate) id: String,
    /// The persona every request of the session is made by.
    pub(crate) persona: PersonaView,
    /// When the session was opened.
    #[schema(value_type = String, format = DateTime)]
    pub(crate) created_at: Timestamp,
    /// When it last served a request: the end of its last fetch, and while one
    /// is under way a time not long ago.
    #[schema(value_type = String, format = DateTime)]
    pub(crate) last_used_at: Timestamp,
    /// When it ends unless it is used before: ten idle minutes, which do not
    /// pass while a fetch is under way, and six
    /// hours after it was opened at the latest (`sessions.idle_ttl`,
    /// `sessions.max_lifetime`).
    #[schema(value_type = String, format = DateTime)]
    pub(crate) expires_at: Timestamp,
}

fn view(session: &Session, persona: &Persona, viewer: &Viewer<'_>) -> SessionView {
    SessionView {
        id: session.id.to_string(),
        persona: PersonaView {
            id: viewer.name(persona.id),
            engine: persona.engine.into(),
            claimed_os: persona.claimed_os.into(),
            country: persona.country.map(|country| country.to_string()),
        },
        created_at: stored(session.created_at),
        last_used_at: stored(session.last_used_at),
        expires_at: stored(session.expires_at),
    }
}

fn viewer<'a>(state: &'a ApiState, caller: &Caller) -> Viewer<'a> {
    Viewer {
        key: caller.key.id,
        admin: caller.has(Scope::Admin),
        handles: state.handles(),
    }
}

fn engine(state: &ApiState) -> ApiResult<&EngineParts> {
    state.engine().ok_or_else(|| {
        ApiError::new(
            ErrorCode::Unavailable,
            "no proxy pool is configured, so there is no persona to pin a session to",
        )
    })
}

fn session_id(text: &str) -> ApiResult<SessionId> {
    SessionId::new(text)
        .map_err(|error| ApiError::new(ErrorCode::InvalidSessionId, error.to_string()))
}

/// The address of a host's site, which a scout and a former exit are looked
/// up by.
fn page_of(host: &str) -> ApiResult<url::Url> {
    url::Url::parse(&format!("https://{host}/"))
        .map_err(|_| ApiError::field("domain", "a host name, without a scheme"))
}

/// The scout of the site of `page`, when it has one.
async fn scout_of(engine: &EngineParts, page: &url::Url) -> ApiResult<Option<PersonaId>> {
    engine
        .pipeline
        .scout_at(page)
        .await
        .map_err(|error| scout_not_looked_up(&error))
}

/// What a site's scout that could not be looked up for a new session is
/// answered with: a database out of reach is `503 unavailable`, since no
/// session was opened and nothing was asked of the site; any other failure is
/// `500 internal` (F267).
fn scout_not_looked_up(error: &kage_scheduler::SchedulerError) -> ApiError {
    if error.is_store_unreachable() {
        tracing::warn!(%error, "the database cannot be reached: the request is answered 503");
        ApiError::new(
            ErrorCode::Unavailable,
            "the database cannot be reached now; no session was opened and nothing was asked \
             of the site",
        )
    } else {
        ApiError::internal(error)
    }
}

/// What a session's persona must be.
#[derive(Debug, Clone, Default)]
struct Wanted {
    countries: Vec<CountryCode>,
    engines: Vec<Engine>,
    policy: Option<EffectivePolicy>,
    /// The scout of the domain's site, which reads none of its pages
    /// (spec §14; QA round four's pool0-04).
    scout: Option<PersonaId>,
    /// The personas whose address the domain's site knows as a plain exit:
    /// they read none of its pages either (spec §25, F74).
    former_exits: Vec<PersonaId>,
    /// The domain, normalized: what a new session records, so that its
    /// persona is the last the site's scout is chosen from (F248, F264).
    host: Option<String>,
}

impl Wanted {
    async fn of(
        request: &SessionRequest,
        state: &ApiState,
        engine: &EngineParts,
    ) -> ApiResult<Self> {
        let hints = request.persona.clone().unwrap_or_default();
        let mut countries = Vec::with_capacity(hints.countries.len());
        for country in &hints.countries {
            countries.push(country.parse::<CountryCode>().map_err(|_| {
                ApiError::field(
                    "persona.countries",
                    format!("{country:?} is not a two-letter country code"),
                )
            })?);
        }
        let (policy, scout, former_exits, host) = match &request.domain {
            None => (None, None, Vec::new(), None),
            Some(domain) => {
                let host = normalize_host(domain)
                    .ok_or_else(|| ApiError::field("domain", "a host name, without a scheme"))?;
                let site = page_of(&host)?;
                let scout = scout_of(engine, &site).await?;
                let former_exits = engine
                    .pipeline
                    .former_exits_at(&site)
                    .await
                    .map_err(|error| scout_not_looked_up(&error))?;
                (
                    Some(state.policies().current().domains.resolve(&host)),
                    scout,
                    former_exits,
                    Some(host),
                )
            }
        };
        Ok(Self {
            countries,
            engines: hints.engines.iter().copied().map(Engine::from).collect(),
            policy,
            scout,
            former_exits,
            host,
        })
    }

    /// The first condition a persona fails.
    fn failed_by(&self, persona: &Persona) -> Option<&'static str> {
        self.asked_by(persona)
            .or_else(|| (self.scout == Some(persona.id)).then_some(crate::fetch::SCOUT))
    }

    /// The first condition of the hints, the domain's policy and the
    /// address it has that a persona fails: what does not move while a
    /// session is opened. Whether it is
    /// the site's scout is decided under the site's lock (review of #113).
    fn asked_by(&self, persona: &Persona) -> Option<&'static str> {
        if !self.countries.is_empty()
            && !persona
                .country
                .is_some_and(|country| self.countries.contains(&country))
        {
            return Some("persona.countries");
        }
        if !self.engines.is_empty() && !self.engines.contains(&persona.engine) {
            return Some("persona.engines");
        }
        if let Some(policy) = &self.policy {
            if !policy.allows_engine(persona.engine) {
                return Some("policy.engines");
            }
            if !policy.allows_country(persona.country) {
                return Some("policy.countries");
            }
        }
        if self.former_exits.contains(&persona.id) {
            return Some(crate::fetch::FORMER_EXIT);
        }
        None
    }
}

/// The `Retry-After` of `sessions_limited`: a hint, as `jobs_limited`'s
/// is. A session ends when the caller ends it, or unused.
const SESSIONS_LIMITED_RETRY: std::time::Duration = std::time::Duration::from_secs(60);

/// Refuses a new session of a key that has as many open as
/// `sessions.max_open_per_key` (F264): `429 sessions_limited`, counted in
/// `kage_api_refusals_total{code}`.
fn too_many(open: u64, most: u32) -> ApiError {
    crate::metrics::refusal(ErrorCode::SessionsLimited.as_str());
    ApiError::new(
        ErrorCode::SessionsLimited,
        format!(
            "this key has {open} open session(s), as many as it may have ({most}): end one, or \
             ask again when one ended"
        ),
    )
    .with("open_sessions", open)
    .with("max_open_sessions", most)
    .retry_after(SESSIONS_LIMITED_RETRY)
}

/// Open a session, or return the open one.
///
/// `201` for a new session, `200` for one that is open under the id. The
/// persona is the ready one with the fewest open sessions among those the
/// hints and the domain's policy allow, and never the scout of the domain's
/// site, the persona that asks it for sitemaps and reads none of its pages
/// (`site.scout`), nor one whose address was the site's level 0 exit before
/// (`egress.plain_exit`). While a session for a domain is open its persona
/// becomes the scout of the domain's site only if the site cannot do
/// without one (level 0 leaves by the scout's proxy) and nobody else is
/// left; it is then one the fewest keys hold, the key with the most
/// sessions for the site not counted, so where that key puts its sessions
/// does not move the draw (other keys can still raise the odds against one
/// persona by opening sessions on the others: its session is then refused
/// once, and another is opened). One that was open keeps the domain it
/// was opened for, if any. A key has at most `sessions.max_open_per_key`
/// sessions open; naming one that is open is never refused for it.
#[utoipa::path(
    post,
    path = "/v1/sessions",
    tag = "sessions",
    operation_id = "open_session",
    request_body = SessionRequest,
    responses(
        (status = 201, description = "A new session; its persona is new to this id.", body = SessionView),
        (status = 200, description = "The session was open already.", body = SessionView),
        (status = 409, description = "`no_matching_persona`, or `session_persona_conflict` for an open session whose persona the request excludes.", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "The id or a hint is not well formed.", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "A limit of the key or of the API; `sessions_limited`: the key has as many open sessions as it may have (`sessions.max_open_per_key`); `open_sessions` and `max_open_sessions` say how many.", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "`unavailable`: no proxy pool is configured, so there is no persona to pin a session to, or the database could not be reached to look up the site's scout; no session was opened.", body = Problem, content_type = "application/problem+json"),
    ),
    security(("api_key" = ["sessions"]))
)]
pub(crate) async fn open(
    State(state): State<ApiState>,
    caller: Caller,
    Body(request): Body<SessionRequest>,
) -> ApiResult<Response> {
    caller.require(Scope::Sessions)?;
    let engine = engine(&state)?;
    let id = request.id.as_deref().map(session_id).transpose()?;
    let wanted = Wanted::of(&request, &state, engine).await?;
    let refused = |error| match error {
        SessionError::NoPersona => ApiError::new(
            ErrorCode::NoMatchingPersona,
            "no persona that is ready matches the hints and the domain's policy, other \
             than the scout of the domain's site and those whose address the site \
             knows as a plain exit",
        ),
        SessionError::TooMany { open, most } => too_many(open, most),
        SessionError::Store(error) => ApiError::internal(&error),
    };
    let sessions = engine.personas.sessions();
    let opening = sessions
        .prepare(caller.key.id, id, |persona| {
            wanted.asked_by(persona).is_none()
        })
        .await
        .map_err(refused)?;
    let pinned = match (opening, &wanted.host) {
        (Opening::Open(pinned), _) => *pinned,
        // No scout is chosen for the site between the look at its scout
        // and the session stored (F248). Only that is done under the
        // site's lock: the personas were ranked before (review of #113).
        (Opening::New(prepared), Some(host)) => {
            let site = kage_crawl::site::of_host(host);
            let _choosing = engine.pipeline.choosing_scouts(&site).await;
            let scout = scout_of(engine, &page_of(host)?).await?;
            sessions
                .open_prepared(caller.key.id, prepared, Some(host.clone()), |persona| {
                    scout != Some(persona.id)
                })
                .await
                .map_err(refused)?
        }
        (Opening::New(prepared), None) => sessions
            .open_prepared(caller.key.id, prepared, None, |persona| {
                wanted.failed_by(persona).is_none()
            })
            .await
            .map_err(refused)?,
    };
    // A session that was open is the persona it has; it is not moved to
    // one the request would rather have.
    if !pinned.created
        && let Some(constraint) = wanted.failed_by(&pinned.persona)
    {
        return Err(ApiError::new(
            ErrorCode::SessionPersonaConflict,
            format!(
                "a session is open under this id and its persona does not satisfy {constraint}; \
                 end it first, or use another id"
            ),
        )
        .with("session_id", pinned.session.id.as_str())
        .with("constraint", constraint));
    }
    let status = if pinned.created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    let body = view(&pinned.session, &pinned.persona, &viewer(&state, &caller));
    Ok((status, Json(body)).into_response())
}

/// Look at a session. Looking is not using: the session's idle time does
/// not start again.
#[utoipa::path(
    get,
    path = "/v1/sessions/{id}",
    tag = "sessions",
    operation_id = "get_session",
    params(("id" = String, Path, description = "The session's id.")),
    responses(
        (status = 200, description = "The session.", body = SessionView),
        (status = 404, description = "`session_not_found`: never opened, or ended.", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "`invalid_session_id`: the id is not one a session can have.", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "`unavailable`: the database cannot answer now; send the same request again later.", body = Problem, content_type = "application/problem+json"),
    ),
    security(("api_key" = ["sessions"]))
)]
pub(crate) async fn show(
    State(state): State<ApiState>,
    caller: Caller,
    Path(id): Path<String>,
) -> ApiResult<Json<SessionView>> {
    caller.require(Scope::Sessions)?;
    let id = session_id(&id)?;
    let not_found = || {
        ApiError::new(
            ErrorCode::SessionNotFound,
            "the key has no open session with this id",
        )
    };
    let session = state
        .store()
        .sessions()
        .get(caller.key.id, &id)
        .await
        .map_err(|error| ApiError::store_ask_again(&error))?
        .filter(|session| !session.is_expired(state.clock().now()))
        .ok_or_else(not_found)?;
    let persona = state
        .store()
        .personas()
        .get(session.persona_id)
        .await
        .map_err(|error| ApiError::store_ask_again(&error))?
        .filter(Persona::is_live)
        .ok_or_else(not_found)?;
    // One of the other `egress.mode` has ended, as its next use finds (F648).
    state
        .store()
        .proxies()
        .get(persona.proxy_id)
        .await
        .map_err(|error| ApiError::store_ask_again(&error))?
        .filter(|proxy| state.config().egress.mode.serves(proxy))
        .ok_or_else(not_found)?;
    Ok(Json(view(&session, &persona, &viewer(&state, &caller))))
}

/// End a session. Its persona goes on; the id is free again.
#[utoipa::path(
    delete,
    path = "/v1/sessions/{id}",
    tag = "sessions",
    operation_id = "end_session",
    params(("id" = String, Path, description = "The session's id.")),
    responses(
        (status = 204, description = "The session ended."),
        (status = 404, description = "`session_not_found`.", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "`invalid_session_id`: the id is not one a session can have.", body = Problem, content_type = "application/problem+json"),
    ),
    security(("api_key" = ["sessions"]))
)]
pub(crate) async fn end(
    State(state): State<ApiState>,
    caller: Caller,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    caller.require(Scope::Sessions)?;
    let id = session_id(&id)?;
    let existed = state
        .store()
        .sessions()
        .delete(caller.key.id, &id)
        .await
        .map_err(|error| ApiError::internal(&error))?;
    if existed {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::new(
            ErrorCode::SessionNotFound,
            "the key has no session with this id",
        ))
    }
}

#[cfg(test)]
mod tests {
    use kage_core::domain::Engine;
    use kage_core::policy::DomainPolicies;

    use super::Wanted;
    use crate::test_support::persona;

    #[test]
    fn hints_and_a_domains_policy_are_conditions_on_a_sessions_persona() {
        let german_chrome = persona(Engine::Chromium, 155);
        let german_firefox = persona(Engine::Firefox, 156);
        let wanted = |countries: &[&str], engines: &[Engine], policy: Option<&str>| Wanted {
            countries: countries
                .iter()
                .map(|country| country.parse().unwrap())
                .collect(),
            engines: engines.to_vec(),
            policy: policy.map(|yaml| {
                DomainPolicies::from_yaml(yaml)
                    .unwrap()
                    .resolve("example.org")
            }),
            scout: None,
            former_exits: Vec::new(),
            host: None,
        };

        assert_eq!(wanted(&[], &[], None).failed_by(&german_chrome), None);
        assert_eq!(
            wanted(&["AT", "DE"], &[Engine::Chromium], None).failed_by(&german_chrome),
            None
        );
        assert_eq!(
            wanted(&["FR"], &[], None).failed_by(&german_chrome),
            Some("persona.countries")
        );
        assert_eq!(
            wanted(&["DE"], &[Engine::Firefox], None).failed_by(&german_chrome),
            Some("persona.engines")
        );
        assert_eq!(
            wanted(&[], &[Engine::Firefox], None).failed_by(&german_firefox),
            None
        );
        let chrome_only = Some("defaults:\n  engines: [chromium]\n");
        assert_eq!(
            wanted(&[], &[], chrome_only).failed_by(&german_firefox),
            Some("policy.engines")
        );
        assert_eq!(
            wanted(&[], &[], chrome_only).failed_by(&german_chrome),
            None
        );
        let italy = Some("domains:\n  example.org:\n    countries: [IT]\n");
        assert_eq!(
            wanted(&[], &[], italy).failed_by(&german_chrome),
            Some("policy.countries")
        );
        // The scout of the domain's site reads none of its pages
        // (pool0-04); another persona may.
        let scouted = Wanted {
            scout: Some(german_chrome.id),
            ..wanted(&[], &[], None)
        };
        assert_eq!(scouted.failed_by(&german_chrome), Some("site.scout"));
        assert_eq!(scouted.failed_by(&german_firefox), None);
    }
}
