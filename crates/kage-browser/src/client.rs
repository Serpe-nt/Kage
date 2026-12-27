//! The client for one sidecar.

use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use http_body_util::BodyExt as _;
use kage_core::config::Config;
use kage_core::domain::Engine;
use kage_core::secret::Secret;
use kage_core::ssrf::SsrfPolicy;
use serde::Serialize;
use serde::de::DeserializeOwned;
use tracing::Instrument;
use url::Url;
use uuid::Uuid;

use crate::contract::{
    CONTRACT_VERSION, DwellMode, ErrorCode, ErrorResponse, ExportStateRequest, ExportStateResponse,
    FlowEvent, FlowRequest, GeneratePersonaRequest, GeneratePersonaResponse, HealthResponse,
    ImportStateRequest, ImportStateResponse, NavigateRequest, OpenContextRequest,
    OpenContextResponse, PageResult, PermitFlowRequest, PermitFlowResponse, SelftestRequest,
    SelftestResponse, TOKEN_HEADER, UpgradePersonaRequest, UpgradePersonaResponse,
};
use crate::error::BrowserError;
use crate::ssrf::{self, DeniedHop};

/// Where the client finds the trace context of a request it makes: the
/// `traceparent` of the span the request is made in (spec §20). Set once by
/// the binary when it installs its tracer; unset, no header is sent.
static TRACE_CONTEXT: OnceLock<fn() -> Option<String>> = OnceLock::new();

/// Names where the client finds the W3C `traceparent` it sends with every
/// request to a sidecar, so that a sidecar's spans join the trace of the
/// request that asked. The header travels on the compose network to the
/// sidecar alone: a sidecar never hands it to a page or a target. Only the
/// first call counts; whether it did is returned.
pub fn trace_context_from(source: fn() -> Option<String>) -> bool {
    TRACE_CONTEXT.set(source).is_ok()
}

/// What the client sends as `User-Agent`: a sidecar is Kage's own service,
/// not a target.
const USER_AGENT: &str = concat!("kage/", env!("CARGO_PKG_VERSION"));

/// Wait before the first connection retry; it doubles up to [`MAX_BACKOFF`].
const FIRST_BACKOFF: Duration = Duration::from_millis(200);

/// Longest wait between two connection attempts.
const MAX_BACKOFF: Duration = Duration::from_secs(2);

/// How long the answer to a flow's permit may take, which the sidecar gives at
/// once.
const PERMIT_ANSWER: Duration = Duration::from_secs(5);

/// How often the answer to a flow's permit is asked for at most.
const PERMIT_ASKS: u32 = 3;

/// The most of an answer a sidecar may send. A page result with its
/// document, the responses it captured and its log is a few MiB, a flow a
/// few of those. More is not read into memory, whether it comes from a
/// sidecar that was taken over (security review) or from a page or a flow
/// that captured as much ([`BrowserError::AnswerTooLarge`], F304).
pub const MAX_ANSWER_BYTES: usize = 128 * 1024 * 1024;

/// What a navigation has to reach its page when the request does not say:
/// the contract's default.
const DEFAULT_NAVIGATE_TIMEOUT: Duration = Duration::from_secs(60);

/// The longest dwell a persona draws for itself: the sidecar's own cap
/// (spec §10.4).
const HUMAN_DWELL_CAP: Duration = Duration::from_secs(45);

/// What a navigation that asks for an answer to a consent dialog may take
/// beyond its look (F89): the sidecar contract's
/// `CONSENT_ANSWER_ALLOWANCE_MS`, which the sidecar's own bound adds too.
const CONSENT_ANSWER_ALLOWANCE: Duration = Duration::from_secs(30);

/// The look for a consent dialog where the request does not say: the
/// contract's default.
const DEFAULT_CONSENT_LOOK: Duration = Duration::ZERO;

/// What a navigation may take beyond its own times: the flick that is
/// under way when the patience ends, the captures, and the way there and
/// back.
const NAVIGATION_MARGIN: Duration = Duration::from_secs(30);

/// What a self-test page has to arrive when the request does not say: the
/// contract's default.
const DEFAULT_SELFTEST_TIMEOUT: Duration = Duration::from_secs(45);

/// How many times the sidecar loads a self-test page at most: once more
/// after a navigation failure (F95).
const SELFTEST_LOAD_ATTEMPTS: u32 = 2;

/// The sidecar's pause before it loads a self-test page a second time.
const SELFTEST_RETRY_PAUSE: Duration = Duration::from_secs(5);

/// The longest a self-test page is given to finish its own tests after it
/// arrived when the request does not say: above the sidecar's longest
/// default (12 s for a `creepjs` page).
const SELFTEST_SETTLE_ALLOWANCE: Duration = Duration::from_secs(15);

/// The longest a self-test takes when every page takes as long as it may:
/// for each page, reaching it (`timeout_ms`) as many times as the sidecar
/// tries, the pause between two tries, and the time its own tests get
/// (`settle_ms`, else an allowance); and a margin for the evidence files
/// and the way there and back.
///
/// It is derived from the request and from nothing else: a self-test of
/// many pages, or one whose pages are loaded twice, is not cut off at the
/// client's own timeout.
pub fn selftest_bound(request: &SelftestRequest) -> Duration {
    let reach = request
        .timeout_ms
        .map_or(DEFAULT_SELFTEST_TIMEOUT, Duration::from_millis);
    let per_page = |settle_ms: Option<u64>| {
        let settle = settle_ms.map_or(SELFTEST_SETTLE_ALLOWANCE, Duration::from_millis);
        reach * SELFTEST_LOAD_ATTEMPTS
            + SELFTEST_RETRY_PAUSE * (SELFTEST_LOAD_ATTEMPTS - 1)
            + settle
    };
    // Without a page list the sidecar loads its own set: the probe and the
    // echo, two pages with the default times.
    let pages = request
        .pages
        .as_deref()
        .map_or(per_page(None) * 2, |pages| {
            pages.iter().map(|page| per_page(page.settle_ms)).sum()
        });
    pages + NAVIGATION_MARGIN
}

/// The longest a navigation takes when everything in it takes as long as
/// it may: reaching the page (`timeout_ms`), the scrolling (the patience
/// the request gives it, when it gives one), the dwell, the answer to a
/// consent dialog where one is asked for, and a margin.
///
/// It is derived from the request and from nothing else. A visit of a page
/// is never ended by a time that is the same for every page (follow-up
/// F44): whoever waits for a navigation waits this long, the client itself
/// included.
pub fn navigation_bound(request: &NavigateRequest) -> Duration {
    let reach = request
        .timeout_ms
        .map_or(DEFAULT_NAVIGATE_TIMEOUT, Duration::from_millis);
    let fixed_dwell = Duration::from_millis(request.dwell_ms.unwrap_or(0));
    let on_the_page = request.behavior.as_ref().map_or(fixed_dwell, |behavior| {
        let patience = Duration::from_millis(behavior.patience_ms.unwrap_or(0));
        let dwell = match behavior.dwell {
            Some(DwellMode::Human) => HUMAN_DWELL_CAP,
            Some(DwellMode::Fixed) | None => fixed_dwell,
        };
        let consent = behavior.consent.as_ref().map_or(Duration::ZERO, |consent| {
            consent
                .look_ms
                .map_or(DEFAULT_CONSENT_LOOK, Duration::from_millis)
                + CONSENT_ANSWER_ALLOWANCE
        });
        patience + dwell + consent
    });
    reach + on_the_page + NAVIGATION_MARGIN
}

/// The operations of the contract this client calls: all of them. The
/// contract test compares the list with the document, so an endpoint added
/// to the contract is noticed here.
pub const IMPLEMENTED_OPERATIONS: &[&str] = &[
    "health",
    "metrics",
    "generate_persona",
    "upgrade_persona",
    "open_context",
    "close_context",
    "navigate",
    "flow",
    "permit_flow",
    "export_state",
    "import_state",
    "selftest",
];

/// How to reach one sidecar.
#[derive(Debug, Clone)]
pub struct SidecarSettings {
    /// The sidecar's base URL on the compose network.
    pub url: String,
    /// The shared secret.
    pub token: Secret,
    /// How long a connection may take.
    pub connect_timeout: Duration,
    /// How long one call may take, the navigation it runs included.
    pub timeout: Duration,
    /// How often a call is tried again when no connection could be made.
    pub connect_retries: u32,
}

impl SidecarSettings {
    /// The settings of an engine's sidecar from the configuration.
    pub fn from_config(config: &Config, engine: Engine) -> Self {
        let sidecar = &config.sidecar;
        Self {
            url: match engine {
                Engine::Chromium => sidecar.chromium_url.clone(),
                Engine::Firefox => sidecar.firefox_url.clone(),
            },
            token: sidecar.token.clone(),
            connect_timeout: sidecar.connect_timeout.get(),
            timeout: sidecar.timeout.get(),
            connect_retries: sidecar.connect_retries,
        }
    }
}

/// What closing a context found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Closed {
    /// The context was open and is closed now.
    Closed,
    /// The sidecar did not know the context: it was closed before, or it
    /// closed itself after being idle. The same result for the caller.
    AlreadyGone,
}

/// A navigation after Kage's own check of its redirect chain.
#[derive(Debug, Clone, PartialEq)]
pub enum Navigation {
    /// Every hop passed the SSRF guard.
    Page(Box<PageResult>),
    /// A hop was refused. The attempt's outcome is `ssrf_denied`; the
    /// result is kept for the record with everything it captured removed.
    SsrfDenied {
        /// The refused hop.
        denied: DeniedHop,
        /// The page result without its captures.
        result: Box<PageResult>,
    },
}

/// A client for one sidecar container.
#[derive(Clone)]
pub struct SidecarClient {
    http: wreq::Client,
    base: Url,
    token: Secret,
    connect_retries: u32,
    max_answer: usize,
    /// Whether the sidecar spoke Kage's contract when it last said which one
    /// it speaks. The client's clones share it.
    spoke_ours: Arc<AtomicBool>,
}

impl std::fmt::Debug for SidecarClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SidecarClient")
            .field("base", &self.base.as_str())
            .field("token", &self.token)
            .field("connect_retries", &self.connect_retries)
            .field("max_answer", &self.max_answer)
            .finish_non_exhaustive()
    }
}

impl SidecarClient {
    /// Builds a client.
    ///
    /// # Errors
    ///
    /// [`BrowserError::Setup`] when the URL is not an `http` URL or the
    /// HTTP client cannot be built.
    pub fn new(settings: &SidecarSettings) -> Result<Self, BrowserError> {
        let base = Url::parse(&settings.url)
            .ok()
            .filter(|url| url.scheme() == "http" && url.host_str().is_some())
            .ok_or_else(|| {
                BrowserError::Setup(format!("{:?} is not an http:// URL", settings.url))
            })?;
        let http = wreq::Client::builder()
            // A sidecar is reached directly on the compose network, never
            // through a proxy, and never through one named in the environment.
            .no_proxy()
            .user_agent(USER_AGENT)
            .connect_timeout(settings.connect_timeout)
            .timeout(settings.timeout)
            .build()
            .map_err(|error| {
                BrowserError::Setup(format!("cannot build the HTTP client: {error}"))
            })?;
        Ok(Self {
            http,
            base,
            token: settings.token.clone(),
            connect_retries: settings.connect_retries,
            max_answer: MAX_ANSWER_BYTES,
            spoke_ours: Arc::default(),
        })
    }

    /// The same client, reading at most `bytes` of an answer instead of
    /// [`MAX_ANSWER_BYTES`].
    #[must_use]
    pub const fn with_answer_limit(mut self, bytes: usize) -> Self {
        self.max_answer = bytes;
        self
    }

    /// The same client, trying a connection that cannot be made `retries`
    /// more times instead of as often as its settings say: none for a
    /// question that is asked again later anyway.
    #[must_use]
    pub const fn with_connect_retries(mut self, retries: u32) -> Self {
        self.connect_retries = retries;
        self
    }

    /// Reads an answer up to the client's limit.
    async fn read_answer(
        &self,
        operation: &'static str,
        response: wreq::Response,
    ) -> Result<(u16, Vec<u8>), BrowserError> {
        let status = response.status().as_u16();
        let mut answer = Answer::new(operation, response, self.max_answer)?;
        let mut bytes = Vec::new();
        while answer.read(&mut bytes).await? {}
        Ok((status, bytes))
    }

    /// The sidecar's base URL.
    pub fn base_url(&self) -> &Url {
        &self.base
    }

    fn url(&self, path: &str) -> Result<Url, BrowserError> {
        self.base.join(path).map_err(|error| {
            BrowserError::Setup(format!("cannot build the URL of {path}: {error}"))
        })
    }

    /// Sends one request, trying again only while no connection could be
    /// made. Returns the status and the body.
    async fn send(
        &self,
        operation: &'static str,
        method: wreq::Method,
        path: &str,
        body: Option<Vec<u8>>,
    ) -> Result<(u16, Vec<u8>), BrowserError> {
        self.send_within(operation, method, path, body, None).await
    }

    /// [`Self::send`] with a time of its own for this one call in place of
    /// the client's.
    async fn send_within(
        &self,
        operation: &'static str,
        method: wreq::Method,
        path: &str,
        body: Option<Vec<u8>>,
        within: Option<Duration>,
    ) -> Result<(u16, Vec<u8>), BrowserError> {
        let response = self.ask(operation, method, path, body, within).await?;
        self.read_answer(operation, response).await
    }

    /// Sends one request as [`Self::send_within`] and returns the answer as
    /// it begins, its body unread.
    async fn ask(
        &self,
        operation: &'static str,
        method: wreq::Method,
        path: &str,
        body: Option<Vec<u8>>,
        within: Option<Duration>,
    ) -> Result<wreq::Response, BrowserError> {
        let url = self.url(path)?;
        let mut backoff = FIRST_BACKOFF;
        let mut attempts = 0;
        loop {
            attempts += 1;
            let mut request = self
                .http
                .request(method.clone(), url.as_str())
                .header(TOKEN_HEADER, self.token.expose());
            if let Some(traceparent) = TRACE_CONTEXT.get().and_then(|source| source()) {
                request = request.header("traceparent", traceparent);
            }
            if let Some(within) = within {
                request = request.timeout(within);
            }
            if let Some(body) = &body {
                request = request
                    .header("content-type", "application/json")
                    .body(body.clone());
            }
            let failure = match request.send().await {
                Ok(response) => return Ok(response),
                Err(error) => error,
            };
            if failure.is_connect() {
                // Nothing was sent: the call may be made again.
                if attempts > self.connect_retries {
                    return Err(BrowserError::Connect {
                        url: self.base.to_string(),
                        attempts,
                        source: failure,
                    });
                }
                tracing::warn!(
                    operation,
                    attempt = attempts,
                    error = %failure,
                    "the sidecar could not be reached; trying again"
                );
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(MAX_BACKOFF);
                continue;
            }
            return Err(if failure.is_timeout() {
                BrowserError::Timeout { operation }
            } else {
                BrowserError::Transport {
                    operation,
                    source: failure,
                }
            });
        }
    }

    /// Turns an answer that is not a success into the error it carries.
    fn refusal(operation: &'static str, status: u16, body: &[u8]) -> BrowserError {
        match serde_json::from_slice::<ErrorResponse>(body) {
            Ok(error) => BrowserError::Refused {
                operation,
                status,
                code: error.code,
                message: error.message,
            },
            Err(error) => BrowserError::Unexpected {
                operation,
                status,
                detail: error.to_string(),
            },
        }
    }

    /// The JSON body of a request.
    fn body<Request: Serialize>(
        operation: &'static str,
        request: &Request,
    ) -> Result<Vec<u8>, BrowserError> {
        serde_json::to_vec(request).map_err(|error| {
            BrowserError::Setup(format!("cannot write the body of {operation}: {error}"))
        })
    }

    async fn call<Request: Serialize + Sync, Response: DeserializeOwned>(
        &self,
        operation: &'static str,
        method: wreq::Method,
        path: &str,
        request: Option<&Request>,
    ) -> Result<Response, BrowserError> {
        let body = request
            .map(|request| Self::body(operation, request))
            .transpose()?;
        let (status, bytes) = self.send(operation, method, path, body).await?;
        if !(200..300).contains(&status) {
            return Err(Self::refusal(operation, status, &bytes));
        }
        serde_json::from_slice(&bytes).map_err(|error| BrowserError::Unexpected {
            operation,
            status,
            detail: error.to_string(),
        })
    }

    async fn post<Request: Serialize + Sync, Response: DeserializeOwned>(
        &self,
        operation: &'static str,
        path: &str,
        request: &Request,
    ) -> Result<Response, BrowserError> {
        self.call(operation, wreq::Method::POST, path, Some(request))
            .await
    }

    /// `GET /v1/health`: engine, browser version, contexts in use, uptime,
    /// of a sidecar that speaks Kage's own contract. This is the one place
    /// that compares the two (spec §10.2).
    ///
    /// # Errors
    ///
    /// See [`BrowserError`]; [`BrowserError::OtherContract`] when the
    /// sidecar speaks another one, whatever else it says.
    pub async fn health(&self) -> Result<HealthResponse, BrowserError> {
        const OPERATION: &str = "health";
        let (status, bytes) = self
            .send(OPERATION, wreq::Method::GET, "/v1/health", None)
            .await?;
        if !(200..300).contains(&status) {
            return Err(Self::refusal(OPERATION, status, &bytes));
        }
        let unexpected = |error: serde_json::Error| BrowserError::Unexpected {
            operation: OPERATION,
            status,
            detail: error.to_string(),
        };
        // The version is read before the rest, which another contract may
        // give another form.
        let answer: serde_json::Value = serde_json::from_slice(&bytes).map_err(unexpected)?;
        let speaks = answer
            .get("contract_version")
            .and_then(serde_json::Value::as_str);
        if let Some(speaks) = speaks {
            self.spoke_ours
                .store(speaks == CONTRACT_VERSION, Ordering::Relaxed);
        }
        if let Some(speaks) = speaks.filter(|speaks| *speaks != CONTRACT_VERSION) {
            return Err(BrowserError::OtherContract {
                sidecar: speaks.to_owned(),
            });
        }
        serde_json::from_value(answer).map_err(unexpected)
    }

    /// Makes sure that the sidecar speaks Kage's contract, before something
    /// is begun there. It is asked every time: the container behind the
    /// address may have been replaced since. What is begun is only known to
    /// the sidecar that began it, so that an operation on an open context
    /// needs no question of its own.
    async fn speaks_our_contract(&self) -> Result<(), BrowserError> {
        match self.health().await {
            // One of its contexts hangs (F103), which does not keep the
            // others from their work. Its answer names no contract then, so
            // it has to have named Kage's before: a sidecar left behind at an
            // upgrade may hang in a context of the Kage before.
            Err(BrowserError::Refused {
                code: ErrorCode::Internal,
                ..
            }) if self.spoke_ours.load(Ordering::Relaxed) => Ok(()),
            Ok(_) => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// `GET /v1/metrics`: the sidecar's Prometheus metrics as text.
    ///
    /// # Errors
    ///
    /// See [`BrowserError`].
    pub async fn metrics(&self) -> Result<String, BrowserError> {
        let (status, bytes) = self
            .send("metrics", wreq::Method::GET, "/v1/metrics", None)
            .await?;
        if !(200..300).contains(&status) {
            return Err(Self::refusal("metrics", status, &bytes));
        }
        String::from_utf8(bytes).map_err(|error| BrowserError::Unexpected {
            operation: "metrics",
            status,
            detail: error.to_string(),
        })
    }

    /// `POST /v1/personas/generate`: a fingerprint from a seed and
    /// constraints. The same seed gives the same fingerprint.
    ///
    /// # Errors
    ///
    /// See [`BrowserError`]; `invalid_request` when the engine cannot make
    /// such a persona.
    pub async fn generate_persona(
        &self,
        request: &GeneratePersonaRequest,
    ) -> Result<GeneratePersonaResponse, BrowserError> {
        self.speaks_our_contract().await?;
        self.post("generate_persona", "/v1/personas/generate", request)
            .await
    }

    /// `POST /v1/personas/upgrade`: moves a stored
    /// fingerprint to the browser major the sidecar runs, as a browser's own
    /// update moves it; a document of that major comes back unchanged with
    /// `upgraded` false.
    ///
    /// # Errors
    ///
    /// See [`BrowserError`]; `browser_major_mismatch` when the document is of
    /// a newer major than the sidecar's browser.
    pub async fn upgrade_persona(
        &self,
        request: &UpgradePersonaRequest,
    ) -> Result<UpgradePersonaResponse, BrowserError> {
        self.speaks_our_contract().await?;
        self.post("upgrade_persona", "/v1/personas/upgrade", request)
            .await
    }

    /// `POST /v1/contexts`: opens the persona's context, or returns the one
    /// that is open.
    ///
    /// # Errors
    ///
    /// See [`BrowserError`]; `context_limit` when the container is full.
    pub async fn open_context(
        &self,
        request: &OpenContextRequest,
    ) -> Result<OpenContextResponse, BrowserError> {
        self.speaks_our_contract().await?;
        self.post("open_context", "/v1/contexts", request).await
    }

    /// `DELETE /v1/contexts/{id}`: closes a context and flushes its profile.
    /// A context the sidecar no longer knows counts as closed.
    ///
    /// # Errors
    ///
    /// See [`BrowserError`]; `context_busy` while an operation runs on it.
    pub async fn close_context(&self, context: Uuid) -> Result<Closed, BrowserError> {
        self.close(&format!("/v1/contexts/{context}")).await
    }

    /// `DELETE /v1/contexts/{id}?end=true`: closes a context as
    /// [`Self::close_context`] does, and with it whatever still runs on it.
    /// For a process that stops, when nobody waits for that any more.
    ///
    /// # Errors
    ///
    /// See [`BrowserError`].
    pub async fn end_context(&self, context: Uuid) -> Result<Closed, BrowserError> {
        self.close(&format!("/v1/contexts/{context}?end=true"))
            .await
    }

    async fn close(&self, path: &str) -> Result<Closed, BrowserError> {
        let (status, bytes) = self
            .send("close_context", wreq::Method::DELETE, path, None)
            .await?;
        if (200..300).contains(&status) {
            return Ok(Closed::Closed);
        }
        match Self::refusal("close_context", status, &bytes) {
            error if error.is_context_gone() => Ok(Closed::AlreadyGone),
            error => Err(error),
        }
    }

    /// `POST /v1/contexts/{id}/navigate`: loads a page and captures it.
    ///
    /// The result is what the browser did, unchecked. Use
    /// [`Self::navigate_checked`] unless the redirect chain is checked
    /// elsewhere.
    ///
    /// # Errors
    ///
    /// See [`BrowserError`]. A navigation that did not arrive is not an
    /// error: the page result says why.
    pub async fn navigate(
        &self,
        context: Uuid,
        request: &NavigateRequest,
    ) -> Result<PageResult, BrowserError> {
        const OPERATION: &str = "navigate";
        let span = tracing::info_span!(
            "sidecar.navigate",
            otel.kind = "client",
            context = %context,
            outcome = tracing::field::Empty,
            status = tracing::field::Empty,
        );
        let answered = async {
            // A navigation is waited for as long as this one may take, not
            // as long as every call may: a page a persona has the patience
            // to read for minutes is not cut off at the client's own timeout.
            let path = format!("/v1/contexts/{context}/navigate");
            let body = Self::body(OPERATION, request)?;
            let (status, bytes) = self
                .send_within(
                    OPERATION,
                    wreq::Method::POST,
                    &path,
                    Some(body),
                    Some(navigation_bound(request)),
                )
                .await?;
            if !(200..300).contains(&status) {
                return Err(Self::refusal(OPERATION, status, &bytes));
            }
            serde_json::from_slice::<PageResult>(&bytes).map_err(|error| BrowserError::Unexpected {
                operation: OPERATION,
                status,
                detail: error.to_string(),
            })
        }
        .instrument(span.clone())
        .await;
        match &answered {
            Ok(page) => {
                span.record(
                    "outcome",
                    page.error
                        .as_ref()
                        .map_or("ok", |error| error.code.as_str()),
                );
                if let Some(status) = page.status {
                    span.record("status", status);
                }
            }
            Err(error) => {
                span.record("outcome", error.kind());
            }
        }
        answered
    }

    /// Navigates, then checks every hop the browser followed against the
    /// SSRF guard (spec §19). A browser follows redirects by itself, so the
    /// check can only come afterwards; a refused hop turns the result into
    /// [`Navigation::SsrfDenied`] and removes everything it captured.
    ///
    /// # Errors
    ///
    /// See [`BrowserError`].
    pub async fn navigate_checked(
        &self,
        context: Uuid,
        request: &NavigateRequest,
        policy: &SsrfPolicy,
        max_redirects: usize,
    ) -> Result<Navigation, BrowserError> {
        let mut result = self.navigate(context, request).await?;
        Ok(match ssrf::check_chain(&result, policy, max_redirects) {
            Ok(()) => Navigation::Page(Box::new(result)),
            Err(denied) => {
                tracing::warn!(
                    context = %context,
                    hop = denied.hop,
                    reason = denied.reason.loggable(),
                    "a browser navigation followed a hop the SSRF guard refuses"
                );
                ssrf::drop_captures(&mut result);
                Navigation::SsrfDenied {
                    denied,
                    result: Box::new(result),
                }
            }
        })
    }

    /// `POST /v1/contexts/{id}/flow`: runs a scripted flow and returns its
    /// events in order, one [`FlowEvent::Step`] per finished step and then
    /// exactly one [`FlowEvent::Final`].
    ///
    /// The sidecar answers with one line of JSON per event, written as the
    /// steps finish; the whole answer is read before anything is returned,
    /// but for the line a flow asks with before it acts for the first time
    /// (F388): that one goes to `let_act` with its permit as it comes, and
    /// is none of the events returned. The flow sends nothing until
    /// [`Self::permit_flow`] was called with the permit, which `let_act`
    /// does or leaves; the rest of the answer is read once it is done.
    ///
    /// Like [`Self::navigate`], the page results in the events are what the
    /// browser did, unchecked: [`ssrf::check_chain`] reads each of them as
    /// it reads a navigation's.
    ///
    /// # Errors
    ///
    /// See [`BrowserError`]. A flow refused before its first step is
    /// [`BrowserError::Refused`] like any other call, for example with
    /// `context_busy`. [`BrowserError::FlowInterrupted`] when the answer
    /// ends without its final event: the flow broke after the sidecar had
    /// begun to answer, and the error carries the steps that did finish.
    /// A step that failed is not an error: its event and the final one say
    /// so.
    pub async fn flow<LetAct, Done>(
        &self,
        context: Uuid,
        request: &FlowRequest,
        mut let_act: LetAct,
    ) -> Result<Vec<FlowEvent>, BrowserError>
    where
        LetAct: FnMut(Uuid) -> Done + Send,
        Done: Future<Output = ()> + Send,
    {
        let span = tracing::info_span!(
            "sidecar.flow",
            otel.kind = "client",
            context = %context,
            outcome = tracing::field::Empty,
        );
        let answered = async {
            let body = Self::body("flow", request)?;
            let path = format!("/v1/contexts/{context}/flow");
            let response = self
                .ask("flow", wreq::Method::POST, &path, Some(body), None)
                .await?;
            let status = response.status().as_u16();
            if !(200..300).contains(&status) {
                let (status, bytes) = self.read_answer("flow", response).await?;
                return Err(Self::refusal("flow", status, &bytes));
            }
            let mut answer = Answer::new("flow", response, self.max_answer)?;
            let mut lines = Lines::default();
            let mut events = FlowEvents::new(status);
            let mut more = true;
            while more {
                more = answer.read(&mut lines.bytes).await?;
                while let Some(line) = lines.next(!more) {
                    if let Some(permit) = events.take(&line)? {
                        let_act(permit).await;
                    }
                }
            }
            events.end()
        }
        .instrument(span.clone())
        .await;
        let outcome = match &answered {
            Ok(events) => match events.last() {
                Some(FlowEvent::Final { ok: true, .. }) => "ok",
                _ => "failed",
            },
            Err(error) => error.kind(),
        };
        span.record("outcome", outcome);
        answered
    }

    /// `POST /v1/contexts/{id}/flow/permit`: lets the flow that asked with
    /// `permit` act, and says whether it was let, by this call or an earlier
    /// one. `false`: it had given up, sent nothing, and will send nothing.
    /// Asked again where the answer is lost.
    ///
    /// # Errors
    ///
    /// See [`BrowserError`]. After any of them the flow may have been let
    /// act: a context or a permit that the sidecar does not know may be one
    /// it has forgotten.
    pub async fn permit_flow(&self, context: Uuid, permit: Uuid) -> Result<bool, BrowserError> {
        const OPERATION: &str = "permit_flow";
        let path = format!("/v1/contexts/{context}/flow/permit");
        let body = Self::body(OPERATION, &PermitFlowRequest { permit })?;
        let mut asked = 1;
        let (status, bytes) = loop {
            let answer = self
                .send_within(
                    OPERATION,
                    wreq::Method::POST,
                    &path,
                    Some(body.clone()),
                    Some(PERMIT_ANSWER),
                )
                .await;
            match answer {
                // The answer to one permit is the same each time.
                Err(BrowserError::Timeout { .. } | BrowserError::Transport { .. })
                    if asked < PERMIT_ASKS =>
                {
                    asked += 1;
                }
                answer => break answer?,
            }
        };
        if !(200..300).contains(&status) {
            return Err(Self::refusal(OPERATION, status, &bytes));
        }
        let answer: PermitFlowResponse =
            serde_json::from_slice(&bytes).map_err(|error| BrowserError::Unexpected {
                operation: OPERATION,
                status,
                detail: error.to_string(),
            })?;
        Ok(answer.taken)
    }

    /// `POST /v1/contexts/{id}/state/export`: cookies and storage of an origin.
    ///
    /// # Errors
    ///
    /// See [`BrowserError`].
    pub async fn export_state(
        &self,
        context: Uuid,
        request: &ExportStateRequest,
    ) -> Result<ExportStateResponse, BrowserError> {
        self.post(
            "export_state",
            &format!("/v1/contexts/{context}/state/export"),
            request,
        )
        .await
    }

    /// `POST /v1/contexts/{id}/state/import`: puts cookies of an origin
    /// into the context.
    ///
    /// # Errors
    ///
    /// See [`BrowserError`].
    pub async fn import_state(
        &self,
        context: Uuid,
        request: &ImportStateRequest,
    ) -> Result<ImportStateResponse, BrowserError> {
        self.post(
            "import_state",
            &format!("/v1/contexts/{context}/state/import"),
            request,
        )
        .await
    }

    /// `POST /v1/contexts/{id}/selftest`: loads the detection page set and
    /// returns findings and a score.
    ///
    /// # Errors
    ///
    /// See [`BrowserError`].
    pub async fn selftest(
        &self,
        context: Uuid,
        request: &SelftestRequest,
    ) -> Result<SelftestResponse, BrowserError> {
        const OPERATION: &str = "selftest";
        // A self-test is waited for as long as its pages may take, each
        // loaded twice at worst ([`selftest_bound`]), not as long as every
        // call may.
        let path = format!("/v1/contexts/{context}/selftest");
        let body = Self::body(OPERATION, request)?;
        let (status, bytes) = self
            .send_within(
                OPERATION,
                wreq::Method::POST,
                &path,
                Some(body),
                Some(selftest_bound(request)),
            )
            .await?;
        if !(200..300).contains(&status) {
            return Err(Self::refusal(OPERATION, status, &bytes));
        }
        serde_json::from_slice(&bytes).map_err(|error| BrowserError::Unexpected {
            operation: OPERATION,
            status,
            detail: error.to_string(),
        })
    }
}

/// The body of an answer, read as it comes, up to a limit.
struct Answer {
    operation: &'static str,
    body: Pin<Box<wreq::Response>>,
    limit: usize,
    /// How much of the limit is left.
    left: usize,
}

impl Answer {
    fn new(
        operation: &'static str,
        response: wreq::Response,
        limit: usize,
    ) -> Result<Self, BrowserError> {
        let declared = response.content_length().unwrap_or(0);
        if usize::try_from(declared).map_or(true, |declared| declared > limit) {
            return Err(BrowserError::AnswerTooLarge { operation, limit });
        }
        Ok(Self {
            operation,
            body: Box::pin(response),
            limit,
            left: limit,
        })
    }

    /// Adds the next part of the body to `bytes`; `false` at its end.
    async fn read(&mut self, bytes: &mut Vec<u8>) -> Result<bool, BrowserError> {
        let operation = self.operation;
        let frame = match self.body.frame().await {
            None => return Ok(false),
            Some(Ok(frame)) => frame,
            Some(Err(error)) if error.is_timeout() => {
                return Err(BrowserError::Timeout { operation });
            }
            Some(Err(source)) => return Err(BrowserError::Transport { operation, source }),
        };
        // Trailers carry no content.
        if let Ok(data) = frame.into_data() {
            // Dropping the response abandons the rest of it.
            self.left = self
                .left
                .checked_sub(data.len())
                .ok_or(BrowserError::AnswerTooLarge {
                    operation,
                    limit: self.limit,
                })?;
            bytes.extend_from_slice(&data);
        }
        Ok(true)
    }
}

/// Cuts what has come of an answer into lines.
#[derive(Default)]
struct Lines {
    /// What has come and is in no line yet.
    bytes: Vec<u8>,
    /// How much of it was looked through for the end of a line: a line may
    /// hold a whole page and come in thousands of parts.
    seen: usize,
}

impl Lines {
    /// The next whole line, without its end; what is left once the answer
    /// is `over`.
    fn next(&mut self, over: bool) -> Option<Vec<u8>> {
        let end = self.bytes[self.seen..]
            .iter()
            .position(|byte| *byte == b'\n');
        let Some(end) = end else {
            self.seen = self.bytes.len();
            let last = over && !self.bytes.is_empty();
            return last.then(|| {
                self.seen = 0;
                std::mem::take(&mut self.bytes)
            });
        };
        let rest = self.bytes.split_off(self.seen + end + 1);
        self.seen = 0;
        let mut line = std::mem::replace(&mut self.bytes, rest);
        line.pop();
        Some(line)
    }
}

/// The events of a flow's answer: one per line, the steps first and one
/// final event last.
struct FlowEvents {
    status: u16,
    /// How many lines were read.
    lines: usize,
    events: Vec<FlowEvent>,
    finished: bool,
}

impl FlowEvents {
    const fn new(status: u16) -> Self {
        Self {
            status,
            lines: 0,
            events: Vec::new(),
            finished: false,
        }
    }

    /// Reads one line. Returns the permit when the flow asks with it.
    fn take(&mut self, line: &[u8]) -> Result<Option<Uuid>, BrowserError> {
        let status = self.status;
        let unexpected = |detail: String| BrowserError::Unexpected {
            operation: "flow",
            status,
            detail,
        };
        self.lines += 1;
        let number = self.lines;
        // A line may end in `\r\n`, and an empty one is no event.
        let line = line.trim_ascii();
        if line.is_empty() {
            return Ok(None);
        }
        if self.finished {
            return Err(unexpected(format!("line {number} follows the final event")));
        }
        let event: FlowEvent = serde_json::from_slice(line)
            .map_err(|error| unexpected(format!("line {number} is not a flow event: {error}")))?;
        if let FlowEvent::Acts { permit, .. } = event {
            return Ok(Some(permit));
        }
        self.finished = matches!(event, FlowEvent::Final { .. });
        self.events.push(event);
        Ok(None)
    }

    /// The events, once the answer is over.
    fn end(self) -> Result<Vec<FlowEvent>, BrowserError> {
        if self.finished {
            Ok(self.events)
        } else {
            Err(BrowserError::FlowInterrupted { steps: self.events })
        }
    }
}
