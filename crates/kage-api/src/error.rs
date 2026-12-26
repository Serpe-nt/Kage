//! Errors as RFC 9457 problem details with a stable `code` (spec §16.1).
//!
//! Every answer that is not a success is a document of the media type
//! `application/problem+json`:
//!
//! ```json
//! {
//!   "type": "urn:kage:problem:header_denied",
//!   "title": "A header cannot be set by a caller",
//!   "status": 422,
//!   "detail": "the header \"User-Agent\" cannot be set by a caller: it is the persona's identity",
//!   "code": "header_denied",
//!   "request_id": "0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8e",
//!   "header": "User-Agent"
//! }
//! ```
//!
//! `code` is the contract: clients branch on it, and a code never changes
//! its meaning. `title` belongs to the code, `detail` to the occurrence.
//! Further members say what a client needs to act (`header`, `field`,
//! `retry_after_s`, `constraint`); `docs/runbooks/api.md`, "When a request is
//! refused", names them all, and a test holds it to that.
//!
//! A problem never carries a proxy's address, a persona's real id or a
//! sidecar's message: what went wrong inside is logged under the request's
//! id, and the caller gets the code.

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use axum::Json;
use axum::http::header::{CONTENT_TYPE, HeaderValue, RETRY_AFTER, WWW_AUTHENTICATE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use kage_core::ids::RequestId;
use serde::Serialize;
use serde_json::Value;
use utoipa::ToSchema;

use crate::schema::FreeForm;

/// The media type of a problem document.
pub const PROBLEM_JSON: &str = "application/problem+json";

macro_rules! error_codes {
    ($( $(#[$meta:meta])* $variant:ident => ($name:literal, $status:ident, $title:literal), )+) => {
        /// The stable codes of the API's errors (spec §16.1). The name is
        /// what a problem document carries as `code`.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, ToSchema)]
        #[serde(rename_all = "snake_case")]
        pub enum ErrorCode {
            $( $(#[$meta])* $variant, )+
        }

        impl ErrorCode {
            /// Every code.
            pub const ALL: &'static [Self] = &[ $( Self::$variant ),+ ];

            /// The code as a problem document carries it.
            pub const fn as_str(self) -> &'static str {
                match self { $( Self::$variant => $name, )+ }
            }

            /// The HTTP status the code is answered with.
            pub const fn status(self) -> StatusCode {
                match self { $( Self::$variant => StatusCode::$status, )+ }
            }

            /// What the code means, in a sentence that never changes.
            pub const fn title(self) -> &'static str {
                match self { $( Self::$variant => $title, )+ }
            }
        }
    };
}

error_codes! {
    /// The request carries no `Authorization: Bearer` header.
    MissingKey => ("missing_key", UNAUTHORIZED, "The request carries no API key"),
    /// The key is malformed, unknown, or its secret is wrong.
    InvalidKey => ("invalid_key", UNAUTHORIZED, "The API key is not valid"),
    /// The key is valid and was disabled.
    KeyDisabled => ("key_disabled", UNAUTHORIZED, "The API key is disabled"),
    /// The key lacks the scope the endpoint needs.
    ScopeMissing => ("scope_missing", FORBIDDEN, "The API key lacks a scope this endpoint needs"),
    /// Too many requests per minute, for the key or for the whole API.
    RateLimited => ("rate_limited", TOO_MANY_REQUESTS, "Too many requests"),
    /// The key has as many requests in flight as it may have.
    ConcurrencyLimited => ("concurrency_limited", TOO_MANY_REQUESTS, "Too many requests in flight for this key"),
    /// The key has as many open jobs, as many items of them waiting, or as
    /// many fetches carried on as jobs open, as it may have
    /// (`jobs.max_open_per_key`, `jobs.max_queued_items_per_key`,
    /// `jobs.max_open_carried_per_key`; the security review's L2).
    JobsLimited => ("jobs_limited", TOO_MANY_REQUESTS, "The key has as many open jobs, waiting items or carried fetches as it may have"),
    /// The key has as many open sessions as it may have
    /// (`sessions.max_open_per_key`, F264).
    SessionsLimited => ("sessions_limited", TOO_MANY_REQUESTS, "The key has as many open sessions as it may have"),
    /// The key's daily page budget is used up.
    BudgetExhausted => ("budget_exhausted", TOO_MANY_REQUESTS, "The key's daily page budget is used up"),
    /// The body is not the JSON the endpoint takes.
    InvalidRequest => ("invalid_request", BAD_REQUEST, "The request is not what this endpoint takes"),
    /// A field is out of range or contradicts another.
    ValidationFailed => ("validation_failed", UNPROCESSABLE_ENTITY, "A field of the request is not acceptable"),
    /// The URL is not an http or https URL, or is too long.
    InvalidUrl => ("invalid_url", UNPROCESSABLE_ENTITY, "The URL cannot be fetched"),
    /// The SSRF guard refuses the URL: a name that never names a public
    /// site, an address in a denied range, a port the browsers refuse to
    /// connect to (spec §19), or, under `security.resolve_on_host`, a name
    /// that resolves into a denied range or to nothing.
    SsrfDenied => ("ssrf_denied", UNPROCESSABLE_ENTITY, "The URL points where Kage does not go"),
    /// A header is one a caller may not set.
    HeaderDenied => ("header_denied", UNPROCESSABLE_ENTITY, "A header cannot be set by a caller"),
    /// A header's name or value cannot be sent, or it is given twice.
    HeaderInvalid => ("header_invalid", UNPROCESSABLE_ENTITY, "A header cannot be sent as written"),
    /// A header has no known place in a `fetch()` or `XMLHttpRequest`, or a
    /// script cannot always set it.
    HeaderNotPlaceable => ("header_not_placeable", UNPROCESSABLE_ENTITY, "A header cannot be sent in such a request as a browser would send it"),
    /// The request names no `level` (spec §25): nothing is decided for
    /// the caller.
    LevelRequired => ("level_required", UNPROCESSABLE_ENTITY, "The request names no level"),
    /// The level is below the floor the site's policy sets (`min_level`);
    /// a request is never raised.
    LevelBelowPolicy => ("level_below_policy", UNPROCESSABLE_ENTITY, "The policy for the site asks for a higher level"),
    /// No persona the request and the site's policy allow can be fetched at
    /// the level: level 1 while no configured engine major has an http
    /// profile, or only engines without one may serve the request.
    LevelUnavailable => ("level_unavailable", UNPROCESSABLE_ENTITY, "No persona this request may have can be fetched at this level"),
    /// `include` asks for something the level cannot give.
    LevelIncludeConflict => ("level_include_conflict", UNPROCESSABLE_ENTITY, "The level cannot produce what include asks for"),
    /// A `fetch()` or `XMLHttpRequest` was asked for at another level than 1.
    LevelKindConflict => ("level_kind_conflict", UNPROCESSABLE_ENTITY, "Only level 1 sends a fetch() or an XMLHttpRequest"),
    /// A method, a body or caller headers were given at level 2 or 3.
    LevelNeedsHttp => ("level_needs_http", UNPROCESSABLE_ENTITY, "A browser visit is a plain navigation: a method, a body and headers need level 0 or 1"),
    /// A session was named at level 0, which has no persona.
    SessionNeedsPersona => ("session_needs_persona", UNPROCESSABLE_ENTITY, "A session is a persona's, and level 0 has none"),
    /// A `fetch()` or `XMLHttpRequest` was asked for without its page.
    RequestKindNeedsReferer => ("request_kind_needs_referer", UNPROCESSABLE_ENTITY, "A fetch() or XMLHttpRequest needs the page that makes it as its Referer"),
    /// A browser would preflight the request, and Kage cannot send that
    /// preflight as the browser does.
    PreflightRequired => ("preflight_required", UNPROCESSABLE_ENTITY, "A browser would send a preflight before this request"),
    /// A script of a page on `https` would ask plain `http`, which no browser
    /// sends.
    MixedContent => ("mixed_content", UNPROCESSABLE_ENTITY, "A browser's page on https does not ask plain http"),
    /// `timeout_ms` leaves a browser no time to behave like a person.
    TimeoutTooShort => ("timeout_too_short", UNPROCESSABLE_ENTITY, "The timeout is shorter than an attempt needs"),
    /// `cache_ttl_s` is longer than results of the site may be served for.
    CacheTtlTooLong => ("cache_ttl_too_long", UNPROCESSABLE_ENTITY, "Results are not served from the cache for that long"),
    /// The pacing profile is not defined, or an inline profile is invalid.
    InvalidPacing => ("invalid_pacing", UNPROCESSABLE_ENTITY, "The pacing asked for cannot be used"),
    /// The session id is not 1 to 64 characters of `[A-Za-z0-9_.-]`.
    InvalidSessionId => ("invalid_session_id", UNPROCESSABLE_ENTITY, "The session id is not well formed"),
    /// The key has no open session with this id.
    SessionNotFound => ("session_not_found", NOT_FOUND, "The key has no open session with this id"),
    /// The session's persona is not one the request or the policy allows.
    SessionPersonaConflict => ("session_persona_conflict", CONFLICT, "The session's persona is not one this request may use"),
    /// No ready persona matches what a new session asks for.
    NoMatchingPersona => ("no_matching_persona", CONFLICT, "No ready persona matches"),
    /// Nothing is served under this path.
    NotFound => ("not_found", NOT_FOUND, "Nothing is here"),
    /// The method is not one the path takes.
    MethodNotAllowed => ("method_not_allowed", METHOD_NOT_ALLOWED, "The method is not allowed here"),
    /// No such result, or it is another key's.
    ResultNotFound => ("result_not_found", NOT_FOUND, "No such result"),
    /// No such artifact, or it is another key's, or it has expired.
    ArtifactNotFound => ("artifact_not_found", NOT_FOUND, "No such artifact"),
    /// No such persona.
    PersonaNotFound => ("persona_not_found", NOT_FOUND, "No such persona"),
    /// No such proxy.
    ProxyNotFound => ("proxy_not_found", NOT_FOUND, "No such proxy"),
    /// No such API key.
    KeyNotFound => ("key_not_found", NOT_FOUND, "No such API key"),
    /// No such job, or it is another key's.
    JobNotFound => ("job_not_found", NOT_FOUND, "No such job"),
    /// The `Idempotency-Key` named another request before.
    IdempotencyKeyReused => ("idempotency_key_reused", CONFLICT, "The Idempotency-Key was used for another request"),
    /// The job's webhook names a receiver the operator did not list.
    WebhookOriginNotAllowed => ("webhook_origin_not_allowed", UNPROCESSABLE_ENTITY, "The webhook's receiver is not one the operator listed"),
    /// A flow asks for a step done by the browser's driver where the
    /// domain's policy does not allow it.
    DriverInputDenied => ("driver_input_denied", UNPROCESSABLE_ENTITY, "The domain's policy does not allow steps done by the driver"),
    /// The thing is not in a state the action applies to.
    Conflict => ("conflict", CONFLICT, "The action does not apply to the current state"),
    /// The request body is larger than the server takes.
    PayloadTooLarge => ("payload_too_large", PAYLOAD_TOO_LARGE, "The request body is too large"),
    /// The request target is longer than the server takes.
    UriTooLong => ("uri_too_long", URI_TOO_LONG, "The request target is too long"),
    /// The request has more headers, or longer ones, than the server takes.
    HeadersTooLarge => ("headers_too_large", REQUEST_HEADER_FIELDS_TOO_LARGE, "The request's headers are too large"),
    /// The body is not `application/json`.
    UnsupportedMediaType => ("unsupported_media_type", UNSUPPORTED_MEDIA_TYPE, "The body must be application/json"),
    /// The client took too long to send the request, or the server to answer.
    RequestTimeout => ("request_timeout", REQUEST_TIMEOUT, "The request took too long"),
    /// Nothing can be fetched: no proxy pool is configured, or the server stops.
    Unavailable => ("unavailable", SERVICE_UNAVAILABLE, "The service cannot do this now"),
    /// Something failed inside Kage; the log has it under the request id.
    Internal => ("internal", INTERNAL_SERVER_ERROR, "Something failed inside Kage"),
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A problem document (RFC 9457).
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct Problem {
    /// Identifies the kind of problem: `urn:kage:problem:<code>`.
    #[serde(rename = "type")]
    pub kind: String,
    /// What the code means; the same for every occurrence.
    pub title: String,
    /// The HTTP status.
    pub status: u16,
    /// What happened this time.
    pub detail: String,
    /// The stable code clients branch on.
    pub code: ErrorCode,
    /// The id of the request, as in `X-Request-Id`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<String>, format = Uuid)]
    pub request_id: Option<RequestId>,
    /// What a client needs to act on the problem: for example `header`,
    /// `field`, `retry_after_s`, `constraint`. The runbook
    /// `docs/runbooks/api.md` names them all.
    #[serde(flatten)]
    #[schema(value_type = FreeForm)]
    pub extensions: BTreeMap<String, Value>,
}

/// An error of the API: a code, what happened, and what the answer adds.
#[derive(Debug, Clone, PartialEq)]
pub struct ApiError {
    code: ErrorCode,
    detail: String,
    extensions: BTreeMap<String, Value>,
    retry_after: Option<Duration>,
    request_id: Option<RequestId>,
}

impl ApiError {
    /// An error with this code; `detail` says what happened this time.
    pub fn new(code: ErrorCode, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
            extensions: BTreeMap::new(),
            retry_after: None,
            request_id: None,
        }
    }

    /// A field of the request that is not acceptable.
    pub fn field(field: &str, detail: impl Into<String>) -> Self {
        Self::new(ErrorCode::ValidationFailed, detail).with("field", field)
    }

    /// Something failed inside. The cause is logged, never returned: it
    /// may name an address, a persona or a sidecar.
    pub fn internal(cause: &dyn fmt::Display) -> Self {
        tracing::error!(error = %cause, "an API request failed inside");
        Self::new(
            ErrorCode::Internal,
            "the request failed inside Kage; the log has the cause under the request id",
        )
    }

    /// A failure of the database before anything was asked of a site or
    /// stored (a session, a count of the key's, an `Idempotency-Key` looked
    /// up): `503 unavailable` when the database could not be reached, since
    /// nothing is wrong with the request and sending it again later does
    /// what it asks once; [`ApiError::internal`] when the database refused
    /// the statement for what it is (QA round four F258, as review of #98
    /// answers the scheduler's own lookups).
    pub fn store_before_asking(error: &kage_store::StoreError) -> Self {
        if error.is_connection() {
            tracing::warn!(%error, "the database cannot be reached: the request is answered 503");
            Self::new(
                ErrorCode::Unavailable,
                "the database cannot be reached now; nothing was asked of the site, and no job \
                 and no result was stored",
            )
        } else {
            Self::internal(error)
        }
    }

    /// A failure of the database in a request that may be sent again whatever
    /// became of it: a read, or the cancel of a job. `503 unavailable` when
    /// the database could not run the statement now (out of reach, or cut at
    /// a time limit), [`ApiError::internal`] when it refused the statement
    /// for what it is (F406).
    pub fn store_ask_again(error: &kage_store::StoreError) -> Self {
        if error.is_connection() {
            tracing::warn!(%error, "the database cannot answer now: the request is answered 503");
            Self::new(
                ErrorCode::Unavailable,
                "the database cannot answer now; send the same request again later",
            )
        } else {
            Self::internal(error)
        }
    }

    /// The same error with one more member in its problem document.
    #[must_use]
    pub fn with(mut self, name: &str, value: impl Into<Value>) -> Self {
        self.extensions.insert(name.to_owned(), value.into());
        self
    }

    /// The same error with a `Retry-After` header, and `retry_after_s` in
    /// the document: whole seconds, rounded up, at least one.
    #[must_use]
    pub fn retry_after(mut self, wait: Duration) -> Self {
        let seconds = wait.as_secs() + u64::from(wait.subsec_nanos() > 0);
        let seconds = seconds.max(1);
        self.retry_after = Some(Duration::from_secs(seconds));
        self.with("retry_after_s", seconds)
    }

    /// The same error for the request with this id.
    #[must_use]
    pub const fn for_request(mut self, id: RequestId) -> Self {
        self.request_id = Some(id);
        self
    }

    /// The code.
    pub const fn code(&self) -> ErrorCode {
        self.code
    }

    /// What happened.
    pub fn detail(&self) -> &str {
        &self.detail
    }

    /// The problem document of the error.
    pub fn problem(&self) -> Problem {
        Problem {
            kind: format!("urn:kage:problem:{}", self.code),
            title: self.code.title().to_owned(),
            status: self.code.status().as_u16(),
            detail: self.detail.clone(),
            code: self.code,
            request_id: self.request_id,
            extensions: self.extensions.clone(),
        }
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.detail)
    }
}

impl std::error::Error for ApiError {}

/// The error a response was made from, kept in the response's extensions
/// so that the request-id layer can add the id to the document and the
/// audit layer can read the code.
#[derive(Debug, Clone)]
pub(crate) struct Carried(pub(crate) ApiError);

/// The response of an error: the problem document with its headers.
pub(crate) fn respond(error: &ApiError) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static(PROBLEM_JSON));
    if let Some(wait) = error.retry_after {
        headers.insert(RETRY_AFTER, HeaderValue::from(wait.as_secs()));
    }
    if error.code.status() == StatusCode::UNAUTHORIZED {
        headers.insert(
            WWW_AUTHENTICATE,
            HeaderValue::from_static("Bearer realm=\"kage\""),
        );
    }
    let mut response = (error.code.status(), headers, Json(error.problem())).into_response();
    // `Json` sets its own media type; a problem has another.
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static(PROBLEM_JSON));
    response.extensions_mut().insert(Carried(error.clone()));
    response
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        respond(&self)
    }
}

/// What a handler returns.
pub(crate) type ApiResult<T> = Result<T, ApiError>;

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::time::Duration;

    use axum::http::StatusCode;
    use axum::http::header::{CONTENT_TYPE, RETRY_AFTER, WWW_AUTHENTICATE};
    use axum::response::IntoResponse;
    use kage_core::ids::RequestId;

    use super::{ApiError, ErrorCode, PROBLEM_JSON};

    /// F258: a database out of reach before anything was asked of a site
    /// is `503 unavailable`; one that refused the statement for what it is
    /// is Kage's own fault, and says nothing of its cause.
    #[test]
    fn a_database_out_of_reach_before_the_site_is_asked_is_unavailable() {
        let cut = ApiError::store_before_asking(&kage_store::StoreError::Unreachable(
            Duration::from_secs(3),
        ));
        assert_eq!(cut.code(), ErrorCode::Unavailable);
        assert_eq!(cut.code().status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(
            cut.detail().contains("nothing was asked"),
            "{}",
            cut.detail()
        );
        let closed = ApiError::store_before_asking(&kage_store::StoreError::Database(
            sqlx::Error::PoolClosed,
        ));
        assert_eq!(closed.code(), ErrorCode::Unavailable);
        let own = ApiError::store_before_asking(&kage_store::StoreError::Unnamed);
        assert_eq!(own.code(), ErrorCode::Internal);
        assert!(!own.detail().contains("sessions carry"), "{}", own.detail());
    }

    /// F406: a request that may be sent again is told so when the database
    /// cannot answer now, and only then.
    #[test]
    fn a_database_that_cannot_answer_now_is_asked_again() {
        let cut =
            ApiError::store_ask_again(&kage_store::StoreError::Unreachable(Duration::from_secs(3)));
        assert_eq!(cut.code(), ErrorCode::Unavailable);
        assert!(cut.detail().contains("again later"), "{}", cut.detail());
        let own = ApiError::store_ask_again(&kage_store::StoreError::Unnamed);
        assert_eq!(own.code(), ErrorCode::Internal);
    }

    /// F604: the runbook names every member a problem document can have.
    #[test]
    fn the_runbook_names_every_member_of_a_problem() {
        const RUNBOOK: &str = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../docs/runbooks/api.md"
        ));
        let (_, table) = RUNBOOK.split_once("| Member | What it says |").unwrap();
        let named: BTreeSet<&str> = table
            .lines()
            .filter_map(|line| line.strip_prefix("| ")?.split(" | ").next())
            .flat_map(|names| names.split('`').skip(1).step_by(2))
            .collect();

        // A crawl's refused address goes by a name that is no literal.
        let mut given = BTreeSet::from(["seed".to_owned(), "sitemap".to_owned()]);
        let mut open = vec![std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src"
        ))];
        while let Some(path) = open.pop() {
            if path.is_dir() {
                let inside = std::fs::read_dir(&path).unwrap();
                open.extend(inside.map(|entry| entry.unwrap().path()));
                continue;
            }
            let source = std::fs::read_to_string(&path).unwrap();
            // The name is a literal, on the line of the call or the next.
            let members = source.split(".with(").skip(1).filter_map(|rest| {
                let (name, rest) = rest.trim_start().strip_prefix('"')?.split_once('"')?;
                rest.starts_with(',').then(|| name.to_owned())
            });
            given.extend(members);
        }

        assert!(given.len() > 20, "{given:?}");
        let unnamed: Vec<&String> = given
            .iter()
            .filter(|name| !named.contains(name.as_str()))
            .collect();
        assert!(unnamed.is_empty(), "the runbook does not name {unnamed:?}");
    }

    #[test]
    fn codes_are_unique_snake_case_names_with_an_error_status() {
        let names: BTreeSet<&str> = ErrorCode::ALL.iter().map(|code| code.as_str()).collect();
        assert_eq!(names.len(), ErrorCode::ALL.len());
        for code in ErrorCode::ALL {
            let name = code.as_str();
            assert!(
                name.bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte == b'_'),
                "{name}"
            );
            assert!(
                code.status().is_client_error() || code.status().is_server_error(),
                "{name}"
            );
            assert!(
                !code.title().is_empty() && !code.title().ends_with('.'),
                "{name}"
            );
            // The name is what serde writes.
            assert_eq!(serde_json::to_value(code).unwrap(), serde_json::json!(name));
            assert_eq!(code.to_string(), name);
        }
        // It is answered for a header no capture has and for one a script
        // cannot always set: the title is true of both.
        assert_eq!(
            ErrorCode::HeaderNotPlaceable.title(),
            "A header cannot be sent in such a request as a browser would send it"
        );
        // A few that clients are known to branch on never move.
        assert_eq!(ErrorCode::RateLimited.as_str(), "rate_limited");
        assert_eq!(
            ErrorCode::RateLimited.status(),
            StatusCode::TOO_MANY_REQUESTS
        );
        assert_eq!(
            ErrorCode::LevelIncludeConflict.as_str(),
            "level_include_conflict"
        );
        assert_eq!(
            ErrorCode::SessionPersonaConflict.status(),
            StatusCode::CONFLICT
        );
        assert_eq!(ErrorCode::SessionNotFound.status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn a_problem_document_carries_the_code_and_what_a_client_needs() {
        let id = RequestId::new();
        let error = ApiError::new(ErrorCode::HeaderDenied, "the header cannot be set")
            .with("header", "User-Agent")
            .for_request(id);

        let json = serde_json::to_value(error.problem()).unwrap();

        assert_eq!(
            json,
            serde_json::json!({
                "type": "urn:kage:problem:header_denied",
                "title": "A header cannot be set by a caller",
                "status": 422,
                "detail": "the header cannot be set",
                "code": "header_denied",
                "request_id": id.to_string(),
                "header": "User-Agent",
            })
        );
        assert_eq!(error.code(), ErrorCode::HeaderDenied);
        assert_eq!(error.detail(), "the header cannot be set");
        assert_eq!(error.to_string(), "header_denied: the header cannot be set");

        let field = ApiError::field("timeout_ms", "must be at most 300000");
        assert_eq!(field.code(), ErrorCode::ValidationFailed);
        assert_eq!(field.problem().extensions["field"], "timeout_ms");
        // Without a request id the member is left out.
        assert!(
            serde_json::to_value(field.problem())
                .unwrap()
                .get("request_id")
                .is_none()
        );
    }

    #[test]
    fn the_response_is_a_problem_with_its_headers() {
        let limited = ApiError::new(ErrorCode::RateLimited, "slow down")
            .retry_after(Duration::from_millis(1500))
            .into_response();
        assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(limited.headers()[CONTENT_TYPE], PROBLEM_JSON);
        // Whole seconds, rounded up.
        assert_eq!(limited.headers()[RETRY_AFTER], "2");
        assert!(limited.headers().get(WWW_AUTHENTICATE).is_none());

        let soon = ApiError::new(ErrorCode::RateLimited, "slow down").retry_after(Duration::ZERO);
        assert_eq!(soon.problem().extensions["retry_after_s"], 1);

        let unauthorized = ApiError::new(ErrorCode::MissingKey, "no key").into_response();
        assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            unauthorized.headers()[WWW_AUTHENTICATE],
            "Bearer realm=\"kage\""
        );
        assert!(unauthorized.headers().get(RETRY_AFTER).is_none());
    }

    #[test]
    fn what_failed_inside_is_never_told() {
        let error = ApiError::internal(&"connect to 10.1.2.3:5432 refused for persona 0199");

        assert_eq!(error.code(), ErrorCode::Internal);
        let text = serde_json::to_string(&error.problem()).unwrap();
        assert!(
            !text.contains("10.1.2.3") && !text.contains("0199"),
            "{text}"
        );
    }
}
