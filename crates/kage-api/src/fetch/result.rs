//! The result of a fetch as the API returns it (spec §16.5).
//!
//! The same document answers `POST /v1/fetch` and `GET /v1/results/{id}`.
//! The first is built from what the pipeline just did, the second from
//! what was stored, and both say the same: what the answer says of the
//! visit besides the page (`pacing`, `behavior`, `console`,
//! `side_effects`) is stored with the result (follow-up F36). A fetch that
//! was answered from the response cache is the second kind from the
//! start: the stored result of the visit that filled the cache, under the
//! request's own id, with `cached: true` and no attempts; what the
//! persona did on the page, the browser's log and what a capture fired
//! are that visit's, the pacing is the request's own.
//!
//! What a result shows of the pool depends on who asks (spec §19). A key
//! without the `admin` scope sees its persona as a handle
//! ([`crate::handle`]) with the engine, the claimed system and the
//! country, and nothing of a proxy. The values of the cookies a site set
//! are left out for everyone unless `security.expose_set_cookie` is on.

use std::collections::BTreeMap;

use base64::Engine as _;
use jiff::Timestamp;
use kage_browser::contract::{BodyEncoding, PageResult, ScrollEnd};
use kage_core::domain::{
    ArtifactKind, ArtifactRef, Attempt, BehaviorDone, ClaimedOs, ConsentDone, ConsoleEntry, Exit,
    FetchRecord, Header, Level, PacingApplied, PersonaSummary, Render, Timing, Visit,
};
use kage_core::ids::{ApiKeyId, ArtifactId, PersonaId, RequestId};
use kage_core::outcome::{Block, Outcome};
use kage_core::seed::Seed;
use kage_scheduler::FetchReport;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use super::request::{EngineField, Include, Included};
use crate::advisory::Advisory;
use crate::handle::Handles;
use crate::schema::FreeForm;

/// What an artifact's id starts with in the API.
pub(crate) const ARTIFACT_PREFIX: &str = "art_";

/// An artifact's id as the API writes it: `art_` and 32 hexadecimal
/// characters.
pub(crate) fn artifact_handle(id: ArtifactId) -> String {
    format!("{ARTIFACT_PREFIX}{}", id.as_uuid().simple())
}

/// Reads an artifact's id as the API writes it; the bare UUID is taken
/// too.
pub(crate) fn parse_artifact(text: &str) -> Option<ArtifactId> {
    let text = text.strip_prefix(ARTIFACT_PREFIX).unwrap_or(text);
    uuid::Uuid::try_parse(text).ok().map(ArtifactId::from_uuid)
}

/// How an attempt or a request ended (spec §2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum OutcomeField {
    /// The page was fetched; also a 4xx other than 403 and 429.
    Ok,
    /// A challenge appeared and resolved by itself in the browser.
    ChallengePassed,
    /// A challenge did not resolve.
    ChallengeFailed,
    /// A CAPTCHA stands in front of the content; Kage solves none.
    Captcha,
    /// The site answered with a rate limit.
    RateLimited,
    /// The site refused the request.
    Forbidden,
    /// A success status with nothing behind it.
    SoftBlock,
    /// It failed outside the site's defences; `reason` says where.
    ProviderError,
    /// The attempt ran out of time.
    Timeout,
    /// The guard refused a redirect hop.
    SsrfDenied,
}

impl From<Outcome> for OutcomeField {
    fn from(outcome: Outcome) -> Self {
        match outcome {
            Outcome::Ok => Self::Ok,
            Outcome::ChallengePassed => Self::ChallengePassed,
            Outcome::ChallengeFailed => Self::ChallengeFailed,
            Outcome::Captcha => Self::Captcha,
            Outcome::RateLimited => Self::RateLimited,
            Outcome::Forbidden => Self::Forbidden,
            Outcome::SoftBlock => Self::SoftBlock,
            Outcome::ProviderError => Self::ProviderError,
            Outcome::Timeout => Self::Timeout,
            Outcome::SsrfDenied => Self::SsrfDenied,
        }
    }
}

/// The path an attempt took.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RenderTaken {
    /// The http path.
    Http,
    /// A browser.
    Browser,
}

impl From<Render> for RenderTaken {
    fn from(render: Render) -> Self {
        match render {
            Render::Http => Self::Http,
            Render::Browser => Self::Browser,
        }
    }
}

/// Where a plain client's attempt (level 0) left from: never an address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ExitField {
    /// The host's own connection (`egress.plain: host`).
    Host,
    /// A proxy of the pool: the site's plain exit (`egress.plain: pool`).
    Pool,
}

impl From<Exit> for ExitField {
    fn from(exit: Exit) -> Self {
        match exit {
            Exit::Host => Self::Host,
            Exit::Pool => Self::Pool,
        }
    }
}

/// The operating system a persona claims.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ClaimedOsField {
    /// Windows.
    Windows,
    /// macOS.
    Macos,
    /// Linux.
    Linux,
}

impl From<ClaimedOs> for ClaimedOsField {
    fn from(os: ClaimedOs) -> Self {
        match os {
            ClaimedOs::Windows => Self::Windows,
            ClaimedOs::Macos => Self::Macos,
            ClaimedOs::Linux => Self::Linux,
        }
    }
}

/// One response header. A list keeps the order and repeated names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub(crate) struct HeaderView {
    /// The name as received.
    pub(crate) name: String,
    /// The value. Of a `Set-Cookie` only the cookie's name and attributes:
    /// its value reads `[redacted]` unless the operator exposes it.
    pub(crate) value: String,
}

/// The persona that made a request, as its caller may know it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub(crate) struct PersonaView {
    /// For a key without the `admin` scope a handle (`p_` and 16
    /// hexadecimal characters) that is the same for this key and this
    /// persona every time and means nothing to another key; for an admin
    /// key the persona's id.
    #[schema(example = "p_3f9a6c0d12e4b87a")]
    pub(crate) id: String,
    /// Its engine.
    pub(crate) engine: EngineField,
    /// The operating system it claims.
    pub(crate) claimed_os: ClaimedOsField,
    /// The country its address is in.
    #[schema(example = "DE")]
    pub(crate) country: Option<String>,
}

/// One try at a request: by one persona, or at level 0 by the plain
/// client from its exit. Every member but `seed` is always sent; one that
/// does not apply is null.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub(crate) struct AttemptView {
    /// 1 for the first attempt.
    pub(crate) n: u32,
    /// The path it took.
    pub(crate) render: RenderTaken,
    /// How it ended.
    pub(crate) outcome: OutcomeField,
    /// The status of the response, when one arrived.
    pub(crate) status: Option<u16>,
    /// How long it took, in milliseconds.
    pub(crate) total_ms: u64,
    /// The persona that made it, as in `persona.id`; null at level 0.
    pub(crate) persona: Option<String>,
    /// The engine of that persona; null at level 0.
    pub(crate) engine: Option<EngineField>,
    /// Where a level-0 attempt left from; null for a persona's.
    pub(crate) exit: Option<ExitField>,
    /// Why it ended as it did when the site did not say, for example
    /// `proxy_failed`, `proxy_refused` (the persona's proxy refused the
    /// tunnel to the target, as a provider that will not carry a site
    /// does: neither the site's answer nor a failure of the proxy),
    /// `forwarder_refused` (Kage's own forwarder refused the credential
    /// the persona's client presented: neither the site's answer nor the
    /// proxy's), `persona_gone` (the persona was retired or began to cool
    /// before its page had come: neither the site's answer nor the
    /// proxy's), `too_many_redirects` (more redirects than
    /// `http.max_redirects`, at every level), `redirect_denied` (a
    /// redirect to an address a crawl's `deny` names: not followed at
    /// levels 0 and 1), `redirect_scout` (a level-1 redirect to a site whose
    /// scout, which reads none of its pages, the persona is, or that knows its
    /// address as a plain exit: not followed, and the attempt made again by
    /// another persona), `cors_refused` (the site does not let the page's
    /// script send its request, or follow its redirect, to another origin, or
    /// a redirect leads a page on `https` to plain `http`: not tried again),
    /// `answer_too_large` (what a browser captured is more than Kage reads
    /// of it, 128 MiB: not tried again), `invalid_selector` (the browser
    /// takes `wait.selector`, or a flow step's `selector`, for no CSS: no
    /// site was asked, and it is not tried again), or
    /// `hop_exit_unavailable` (a level-0 redirect to another site whose
    /// own plain exit could not carry traffic: the hop was not asked for).
    pub(crate) reason: Option<String>,
    /// Whether the body of its response was cut at `max_body_bytes`
    /// (spec §9).
    pub(crate) truncated: bool,
    /// The seed its behavior and pauses were drawn from. Admin keys only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) seed: Option<String>,
}

/// Who blocked, and how (spec §12).
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub(crate) struct BlockView {
    /// The vendor, for example `cloudflare`.
    pub(crate) vendor: String,
    /// The kind of block, for example `managed_challenge`.
    #[serde(rename = "type")]
    pub(crate) kind: String,
    /// How sure the signature is, from 0 to 1.
    pub(crate) confidence: f32,
    /// The markers that matched.
    pub(crate) evidence: Vec<String>,
}

impl From<&Block> for BlockView {
    fn from(block: &Block) -> Self {
        Self {
            vendor: block.vendor.as_str().to_owned(),
            kind: block.block_type.as_str().to_owned(),
            confidence: block.confidence,
            evidence: block.evidence.clone(),
        }
    }
}

/// Time per phase of the last attempt, in milliseconds; null for a phase
/// that did not happen on the path taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, ToSchema)]
#[allow(clippy::struct_field_names)] // The names are the API's.
pub(crate) struct TimingView {
    /// TCP to the proxy and the tunnel (http path).
    pub(crate) connect_ms: Option<u64>,
    /// The TLS handshake (http path).
    pub(crate) tls_ms: Option<u64>,
    /// To the first byte of the response.
    pub(crate) ttfb_ms: Option<u64>,
    /// To `DOMContentLoaded` (browser).
    pub(crate) dom_content_loaded_ms: Option<u64>,
    /// To the load event (browser).
    pub(crate) load_ms: Option<u64>,
    /// The whole attempt: on a browser render this includes the time the
    /// persona spent on the page.
    pub(crate) total_ms: u64,
}

impl From<Timing> for TimingView {
    fn from(timing: Timing) -> Self {
        Self {
            connect_ms: timing.connect_ms,
            tls_ms: timing.tls_ms,
            ttfb_ms: timing.ttfb_ms,
            dom_content_loaded_ms: timing.dom_content_loaded_ms,
            load_ms: timing.load_ms,
            total_ms: timing.total_ms,
        }
    }
}

/// The pacing that applied (spec §11).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub(crate) struct PacingView {
    /// The profile's name; `custom` for one sent with the request.
    pub(crate) applied: String,
    /// Whether the request asked for pacing that the policy's lock
    /// overrode.
    pub(crate) request_ignored: bool,
    /// How long the request waited for personas and their slots.
    pub(crate) waited_ms: u64,
}

/// Whose the behavior on the page was.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum BehaviorSource {
    /// The domain policy's default.
    Policy,
    /// The request's, inside what the policy allows.
    Request,
}

/// Why the scrolling of a page ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ScrollEndField {
    /// The persona came as far as it meant to.
    Depth,
    /// Its patience with the page ended first.
    Patience,
    /// The page does not scroll, or not any further.
    Page,
}

impl ScrollEndField {
    /// What a browser says ended the scrolling, as a result shows it.
    /// Kage gives every page a patience, so the time to reach the page
    /// (`budget`) never ends it.
    pub(crate) const fn of(end: ScrollEnd) -> Option<Self> {
        match end {
            ScrollEnd::Depth => Some(Self::Depth),
            ScrollEnd::Patience => Some(Self::Patience),
            ScrollEnd::Page => Some(Self::Page),
            ScrollEnd::Budget => None,
        }
    }

    /// What a result keeps as the end of the scrolling, by its name.
    /// Kage gives every page a patience, so the time to reach the page
    /// (a browser's `budget`) never ends it and is not kept.
    pub(crate) fn named(name: &str) -> Option<Self> {
        match name {
            "depth" => Some(Self::Depth),
            "patience" => Some(Self::Patience),
            "page" => Some(Self::Page),
            _ => None,
        }
    }

    /// Its name.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Depth => "depth",
            Self::Patience => "patience",
            Self::Page => "page",
        }
    }
}

/// What the persona did on the page of the last browser attempt.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub(crate) struct BehaviorView {
    /// Whose it was.
    pub(crate) applied: BehaviorSource,
    /// Whether the request asked for behavior that the policy's lock
    /// overrode.
    pub(crate) request_ignored: bool,
    /// How far the persona meant to scroll the page, from 0 to 1; 0 for
    /// no scrolling.
    pub(crate) scroll_depth: Option<f64>,
    /// How far down the document it came, from 0 to 1; null when the page
    /// was not scrolled or the browser did not say.
    pub(crate) scroll_reached: Option<f64>,
    /// Why the scrolling ended: `depth` (as far as it meant to go),
    /// `patience` (its patience with the page ended first) or `page` (the
    /// page does not go further); null when the page was not scrolled.
    #[schema(example = "depth")]
    pub(crate) scroll_ended_by: Option<ScrollEndField>,
    /// The patience the persona had with this page, in milliseconds: how
    /// long it would have gone on scrolling at most. Kage draws it anew
    /// for every page; `timeout_ms` bounds reaching the page and nothing
    /// after it. Null for a flow, which scrolls where its steps say.
    pub(crate) patience_ms: Option<u64>,
    /// The time spent on the page after it loaded, in milliseconds. For a
    /// flow, the sum over the pages it arrived at.
    pub(crate) dwell_ms: Option<u64>,
    /// Movements of the pointer, an idle hand's included; for a flow, over
    /// all of it.
    pub(crate) moves: Option<u64>,
    /// Notches of the wheel; for a flow, over all of it.
    pub(crate) notches: Option<u64>,
    /// What the persona saw of a consent dialog and what it answered (F89);
    /// left out where none was looked for: the policy of the site the page
    /// is of says `consent: leave`, the policy directory recognises no dialog,
    /// the visit was still (level 2), or a flow.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) consent: Option<ConsentView>,
    /// The seed all of it was drawn from. Admin keys only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) seed: Option<String>,
}

/// How the persona's look for a consent dialog ended (F89).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ConsentOutcomeField {
    /// No dialog the recognisers know showed.
    NotSeen,
    /// The persona clicked the answer and the dialog went away.
    Answered,
    /// The dialog was left with no control for the answer asked: none on
    /// its first layer and no settings to open, or a refusal of one word
    /// that does not say what it refuses (`layer` 1), or no plain refusal
    /// and no save with every choice off on the settings layer the persona
    /// opened (`layer` 2).
    NoControl,
    /// The persona's hand could not come to rest on the control (something
    /// covered it); nothing was clicked.
    NotOnControl,
    /// The persona clicked, and the dialog was still shown after.
    StillShown,
}

impl ConsentOutcomeField {
    /// The outcome a result keeps, by its name.
    fn named(name: &str) -> Option<Self> {
        match name {
            "not_seen" => Some(Self::NotSeen),
            "answered" => Some(Self::Answered),
            "no_control" => Some(Self::NoControl),
            "not_on_control" => Some(Self::NotOnControl),
            "still_shown" => Some(Self::StillShown),
            _ => None,
        }
    }
}

/// An answer to a consent dialog (F89).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ConsentAnswerField {
    /// Everything not essential refused.
    Reject,
    /// Everything accepted.
    Accept,
}

impl ConsentAnswerField {
    /// The answer a result keeps, by its name.
    fn named(name: &str) -> Option<Self> {
        match name {
            "reject" => Some(Self::Reject),
            "accept" => Some(Self::Accept),
            _ => None,
        }
    }
}

/// What the persona saw of a consent dialog on the page and what it
/// answered (spec §16.5, F89). The answer is a click of its own hand, and
/// the site keeps it in the persona's profile: the next visit sees no
/// dialog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub(crate) struct ConsentView {
    /// How it ended.
    #[schema(example = "answered")]
    pub(crate) outcome: ConsentOutcomeField,
    /// The platform whose dialog showed (`onetrust`, `didomi`, ...), or
    /// `text` for one recognised by what its buttons say; null when none
    /// showed.
    #[schema(example = "onetrust")]
    pub(crate) platform: Option<String>,
    /// The answer the site's policy asked for.
    pub(crate) asked: ConsentAnswerField,
    /// The answer the persona clicked; null when it clicked none. A save
    /// of the settings layer with every choice off is `reject`.
    pub(crate) answered: Option<ConsentAnswerField>,
    /// The layer of the dialog the persona answered or left it on: 1 the
    /// first; 2 the settings layer it opened by hand because the first
    /// showed no refusal (one click more); null when no dialog showed.
    #[schema(example = 1, minimum = 1, maximum = 2)]
    pub(crate) layer: Option<u8>,
}

/// What a result keeps of a consent dialog, as the API shows it; nothing
/// for a record it cannot read.
fn consent_of(kept: &ConsentDone) -> Option<ConsentView> {
    Some(ConsentView {
        outcome: ConsentOutcomeField::named(&kept.outcome)?,
        platform: kept.platform.clone(),
        asked: ConsentAnswerField::named(&kept.asked)?,
        answered: match kept.answered.as_deref() {
            Some(answer) => Some(ConsentAnswerField::named(answer)?),
            None => None,
        },
        layer: kept.layer.filter(|layer| (1..=2).contains(layer)),
    })
}

/// One response a script of the page fetched.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub(crate) struct XhrView {
    /// The responses that matched the request's filter: each with `url`,
    /// `method`, `kind` (`xhr` or `fetch`), `status`, `content_type`,
    /// `bytes`, `truncated`, and its body as `body` (text, when it is at
    /// most 256 kB) or as `body_artifact` (an artifact's id). `bytes` is
    /// null where the body could not be had, as for one too large for the
    /// browser to hand over: for a Chrome persona above some 20 MB
    /// unpacked; for a Firefox persona above 16 MB unpacked, above 10 MiB
    /// as sent, or of a size the browser does not tell, where its cache
    /// does not hold it either.
    #[schema(value_type = Vec<FreeForm>)]
    pub(crate) responses: Vec<Value>,
    /// Matching responses that were not kept because the page had more
    /// than `xhr.max_responses`.
    pub(crate) dropped: u64,
}

/// A screenshot or PDF that is not what was asked for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub(crate) struct CaptureNoteView {
    /// `screenshot` or `pdf`.
    pub(crate) capture: String,
    /// `cut`: the file holds the first part of the page, from its top left
    /// corner. `not_taken`: there is no file. `options_ignored`: the file
    /// was made without an option the browser cannot follow.
    pub(crate) kind: String,
    /// Why, in a sentence.
    pub(crate) message: String,
}

/// One entry of the browser's log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub(crate) struct ConsoleView {
    /// `log`, `info`, `warning`, `error` or `debug`.
    pub(crate) level: String,
    /// Where the entry comes from.
    pub(crate) source: String,
    /// The text.
    pub(crate) text: String,
    /// The URL it names, if any.
    pub(crate) url: Option<String>,
}

/// Whether a fetch has finished.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ResultState {
    /// The fetch is still under way.
    Running,
    /// The fetch has ended; `outcome` says how.
    Finished,
}

/// The result of a fetch (spec §16.5).
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub(crate) struct FetchResult {
    /// The request's id, as in `X-Request-Id`; `GET /v1/results/{id}`
    /// returns this document again.
    #[schema(value_type = String, format = Uuid)]
    pub(crate) id: RequestId,
    /// Always `finished` here; a fetch still under way is a
    /// [`FetchAccepted`].
    pub(crate) state: ResultState,
    /// How the request ended. A block is an outcome, not an HTTP error:
    /// the status of this answer is 200 whenever a fetch was made.
    pub(crate) outcome: OutcomeField,
    /// Why it ended without the site's verdict, as a stable name:
    /// `no_persona` (no persona can start in time), `level_unavailable`
    /// (level 1 that only personas of a browser major without a verified
    /// http profile may serve, never asked again; ADR 0017),
    /// `known_as_plain_exit` (the site knows the address of every persona
    /// that could read it as a plain exit of level 0, never asked again:
    /// add a proxy with an address of its own),
    /// `domain_paused`,
    /// `server_errors` (the site paused itself with its own 5xx and
    /// timeouts, at any level: the pause ends after the fetch would have
    /// waited; `retry_at` is its end),
    /// `store` (the database could not be written as the site was to be
    /// asked, and nothing was asked of it: ask again at `retry_at`),
    /// `egress_unsafe`,
    /// `bandwidth_exhausted`, `proxy_failed`, `proxy_refused` (the
    /// persona's proxy refused the tunnel to the target: nothing was
    /// asked of the site, and the proxy is not set aside for it),
    /// `forwarder_refused` (Kage's own forwarder refused the credential
    /// the persona's client presented), `persona_gone` (the persona was
    /// retired or began to cool before its page had come: nothing is counted
    /// against the site), `too_many_redirects` (more
    /// redirects than `http.max_redirects`, at every level),
    /// `redirect_denied` (a crawl's page redirected to an address its
    /// `deny` names, `final_url`: nothing of it is kept),
    /// `redirect_scout` (a redirect led to a site whose scout the persona is,
    /// or that knows its address as a plain exit: the request was a `POST`, or
    /// no other persona could make it), `cors_refused` (the site does not let
    /// the page's script send its request, or follow its redirect, to another
    /// origin, or a redirect leads a page on `https` to plain `http`),
    /// `tab_closed` (a flow whose tab closed before it was done, as a page
    /// can in Firefox: not tried again), `browser_ended` (the browser ended
    /// under a flow), `flow_acted` (a flow that had clicked, typed, pressed
    /// a key or selected was stopped, by what `outcome` says: it is never
    /// run again by itself, so that Kage sends nothing twice; whether to send
    /// the job again is the caller's to say), `post_not_repeated` (a `POST`
    /// that failed as `outcome` says, or whose end was lost with a server, and
    /// that a `GET` would be asked again for: it may have arrived, and the
    /// request gave no `max_retries`), `flow_not_permitted` (Kage
    /// could not write down in time that a flow was about to act: it sent
    /// nothing), `backup_restored` (the operator ended the open flows of a
    /// restored backup: whether this one had acted is not known),
    /// `answer_too_large` (what the browser captured of the page, or of all
    /// the steps of a flow, is more than the 128 MiB Kage reads of it: nothing
    /// of it is kept, and it is not tried again. The site was asked, and what
    /// a flow had clicked or sent by then is done. Ask for less: fewer steps
    /// that capture, a smaller `xhr.max_bytes`), `invalid_selector` (the
    /// browser takes `wait.selector`, or a flow step's `selector`, for no CSS:
    /// no site was asked, and it is not tried again), `timeout`, `interrupted` (the
    /// server stopped while the page was being read), `worker_lost` (its job
    /// lost five workers in a row), `hop_exit_unavailable` (a level-0 redirect
    /// to another site whose own plain exit could not carry traffic now: the
    /// hop was not asked for, and never from another address) and others.
    pub(crate) reason: Option<String>,
    /// When asking again is worth it, when Kage knows: the end of a
    /// domain's pause or of a persona's cooldown.
    #[schema(value_type = Option<String>, format = DateTime)]
    pub(crate) retry_at: Option<Timestamp>,
    /// The level the request was made at (spec §25); null for an item of a
    /// job that ended before its request was stored.
    #[schema(minimum = 0, maximum = 3, example = 3)]
    pub(crate) level: Option<u64>,
    /// The status of the last response.
    pub(crate) status: Option<u16>,
    /// The URL after redirects.
    pub(crate) final_url: Option<String>,
    /// The URLs whose redirects led to `final_url`, in order: those of the
    /// document the result is about. A page that sent the tab on by itself (a
    /// `meta` refresh, a script) is not among them, nor is what led to it.
    pub(crate) redirects: Vec<String>,
    /// The headers of the main response; with `include: ["headers"]`.
    pub(crate) headers: Option<Vec<HeaderView>>,
    /// The document as the browser had it after the page settled; with
    /// `include: ["dom"]`. Null on the http path, which has no DOM: the
    /// document is `raw_body` there.
    pub(crate) dom_html: Option<String>,
    /// The body of the main response as text, read in the encoding a
    /// browser takes for it: its byte order mark, the `charset` of its
    /// `Content-Type`, its `<meta>` or XML declaration, else what its bytes
    /// look like to a browser (windows-1252, `Shift_JIS` and others). JSON is
    /// UTF-8 without a byte order mark that says otherwise, and so is XML that
    /// declares nothing. With `include: ["raw"]`.
    /// Null when the body is not text: `artifacts.raw_body` has its
    /// bytes, always. Where Chrome has a page only as text (one a service
    /// worker answered, one above 8 MB unpacked), that artifact is the text
    /// in UTF-8 with a byte order mark in front. For a file a browser saved instead of showing a page
    /// (the reason `download`, levels 2 and 3) it is that file, with
    /// `include: ["dom"]` too: there is no document then, and `download`
    /// names the file. Null, with no artifact, for a body too large
    /// for the browser to hand over, which does not affect the page: for a
    /// Chrome persona above some 16 MB unpacked; for a Firefox persona above
    /// 16 MB unpacked, above 10 MiB as sent, or of a size the browser does
    /// not tell, where its cache does not hold it either; and for a PDF
    /// Chrome shows that is above 16 MB or came with a
    /// `Content-Encoding`.
    pub(crate) raw_body: Option<String>,
    /// Whether the body of the main response was cut at `max_body_bytes`
    /// (the request's, or `http.max_body_bytes` of the configuration):
    /// `raw_body`, `dom_html`, the stored bodies and `extract` hold its
    /// first part. Such a result is not put into the cache.
    pub(crate) truncated: bool,
    /// What the page says; with `include: ["extract"]`. Null for a fetch
    /// that did not get its page and for a response that is no HTML
    /// document. A `204` without a `Content-Type` has an object with nothing
    /// read in it at levels 0 and 1, and null at levels 2 and 3. Null too
    /// where the document could not be read: `missing` names it then.
    pub(crate) extract: Option<ExtractView>,
    /// The responses the page's scripts fetched; with `include: ["xhr"]`.
    pub(crate) xhr: Option<XhrView>,
    /// The browser's log; with `include: ["console"]`. At most the first
    /// 1000 entries, each text cut at 4096 bytes.
    pub(crate) console: Option<Vec<ConsoleView>>,
    /// What was stored of the page, by kind (`dom_html`, `raw_body`,
    /// `screenshot`, `pdf`): ids for `GET /v1/artifacts/{id}`. There may be
    /// no `pdf` though one was asked for and the fetch succeeded: the browser
    /// could not print the page a flow ended on, or a page's print waited for
    /// an image that did not come. `missing` says so, and `capture_notes` says
    /// why.
    pub(crate) artifacts: BTreeMap<String, String>,
    /// The file the browser saved, when the site answered with one instead
    /// of a page (the reason `download`, levels 2 and 3): its bytes are
    /// `artifacts.raw_body`, its first `max_body_bytes` when it is longer
    /// (`truncated`). Null otherwise.
    pub(crate) download: Option<DownloadView>,
    /// What `include` asked for and the result does not have though the site
    /// answered, each with why; a page that is a block may lack a part too.
    /// Empty when nothing is missing, and where no answer of the site was
    /// read: `outcome` and `reason` say why then. A `dom_html` or `raw_body`
    /// that could not be stored is not listed in the answer to the fetch
    /// that still has it, only in the result read later.
    pub(crate) missing: Vec<MissingView>,
    /// Events a capture fired in the page (`resize` for a full-page
    /// screenshot on chromium, `beforeprint` and `afterprint` for a PDF), or
    /// may have fired, where a print was asked for and gave no file.
    pub(crate) side_effects: Vec<String>,
    /// The screenshot or PDF that is not what was asked for, and why. The
    /// page itself is whole. A PDF of a firefox persona has one where the
    /// paper, the orientation or the backgrounds are not those asked for.
    /// Empty when there is nothing to say.
    pub(crate) capture_notes: Vec<CaptureNoteView>,
    /// Time per phase of the last attempt.
    pub(crate) timing: TimingView,
    /// The persona of the last attempt.
    pub(crate) persona: Option<PersonaView>,
    /// Every attempt, in order.
    pub(crate) attempts: Vec<AttemptView>,
    /// Who blocked and how, when the outcome is a block.
    pub(crate) block: Option<BlockView>,
    /// The pacing that applied to the request. For a result served from
    /// the cache it is the request's own, which waited for nobody.
    pub(crate) pacing: Option<PacingView>,
    /// What the persona did on the page, for a browser attempt. For a
    /// result served from the cache: on the visit that got the page.
    pub(crate) behavior: Option<BehaviorView>,
    /// The session the request was made in.
    pub(crate) session_id: Option<String>,
    /// Whether the result was served from the response cache: nothing was
    /// asked of the site, `attempts` is empty, and the page is the one a
    /// visit at `cached_at` got.
    pub(crate) cached: bool,
    /// When the page of a result served from the cache was fetched.
    #[schema(value_type = Option<String>, format = DateTime)]
    pub(crate) cached_at: Option<Timestamp>,
    /// When the result was stored.
    #[schema(value_type = String, format = DateTime)]
    pub(crate) created_at: Timestamp,
    /// What the caller should know of the request; absent when there is
    /// nothing. `volume_over_a_day`: with this page the key has begun more
    /// pages of the site today than its visitors read there in a day. Only
    /// in the answer to the fetch itself: `GET /v1/results/{id}` and an item
    /// of a job never have it, and a page served from the cache is no visit.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) advisories: Vec<Advisory>,
}

/// A heading of a page's main content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct HeadingView {
    /// 1 for `h1` to 6 for `h6`.
    #[schema(minimum = 1, maximum = 6)]
    pub(crate) level: u8,
    /// Its text.
    pub(crate) text: String,
    /// Its `id`, when it has one: the fragment that links to it.
    pub(crate) id: Option<String>,
}

/// A link of a page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LinkView {
    /// Where it leads, as an absolute address.
    pub(crate) url: String,
    /// Its text.
    pub(crate) text: String,
    /// The tokens of its `rel`, in lower case.
    pub(crate) rel: Vec<String>,
    /// Whether it leads to a page of the site the document was loaded
    /// from (the same registrable domain).
    pub(crate) same_site: bool,
}

/// Why an extraction is not of the whole document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TruncatedField {
    /// The body was cut at `max_body_bytes`: the document is its first
    /// part.
    MaxBodyBytes,
    /// The parse of the page stopped before its end, at its time (ten
    /// seconds; a page nested hundreds of thousands of elements deep) or
    /// because its tree held more than the page has bytes: the document is
    /// what was parsed until then.
    ParseTime,
    /// What is extracted reached the most an extraction holds.
    ExtractSize,
}

/// What a page says (spec §14): read from the document the visit captured,
/// never by a second request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExtractView {
    /// The document's `<title>`.
    pub(crate) title: Option<String>,
    /// `<meta name="description">`.
    pub(crate) description: Option<String>,
    /// `<link rel="canonical">`, as an absolute address.
    pub(crate) canonical: Option<String>,
    /// The language the document says it is in (`<html lang>`).
    pub(crate) lang: Option<String>,
    /// When the page says it was published: from its JSON-LD, else its
    /// `article:` metadata, else other metadata, else the first `<time>`
    /// that says it is that date: by `itemprop` (`datePublished`), by its
    /// class (`published`, `entry-date`) or by `pubdate`. A `<time>` without
    /// such a mark, or without a `datetime`, is not read. In UTC when the page
    /// named a zone, as written when not.
    pub(crate) published_at: Option<String>,
    /// When the page says it was last changed, read the same way; the marks of
    /// a `<time>` are the `itemprop` `dateModified` and the classes `updated`
    /// and `modified`.
    pub(crate) modified_at: Option<String>,
    /// Every `<meta name>` with content, by name in lower case: its values
    /// in document order.
    pub(crate) meta: BTreeMap<String, Vec<String>>,
    /// The OpenGraph properties (`og:`, `article:` and their kin), by
    /// name.
    pub(crate) opengraph: BTreeMap<String, Vec<String>>,
    /// The Twitter card properties, by name.
    pub(crate) twitter: BTreeMap<String, Vec<String>>,
    /// Every JSON-LD block that parses, a top-level array as its members;
    /// at most 64.
    #[schema(value_type = Vec<FreeForm>)]
    pub(crate) jsonld: Vec<Value>,
    /// JSON-LD blocks left out: not JSON, too large, or beyond the 64.
    pub(crate) jsonld_skipped: u32,
    /// The links a reader can see, in document order; null when the
    /// request said `extract.links: false`.
    pub(crate) links: Option<Vec<LinkView>>,
    /// Whether the page held more links than are listed.
    pub(crate) links_truncated: bool,
    /// The headings of the main content, in order. When it holds no `h1`, the
    /// page's first one that a reader sees stands before them: a headline is
    /// often beside the content, and is in neither `text` nor `markdown` then.
    /// One in a navigation, a side bar, a footer, a dialog or an element with
    /// the role `banner` is left out; one in the `<header>` of the page itself
    /// gives way to any other before or in the content.
    pub(crate) headings: Vec<HeadingView>,
    /// The main content as text: what a reader would read, without the
    /// navigation, the side bars and the footer.
    pub(crate) text: String,
    /// The main content as markdown: headings, lists, fenced code with its
    /// language, tables, absolute links. Null when the request said
    /// `extract.markdown: false`.
    pub(crate) markdown: Option<String>,
    /// How many words the main content has: what stands between white spaces,
    /// and every letter of a script that is written without them (Chinese,
    /// Japanese, Thai, Lao, Khmer, Burmese).
    pub(crate) word_count: u64,
    /// Whether the main content has fewer words than `extract.thin_words`
    /// (80 unless configured): the document gave a reader next to nothing.
    /// On the http path that usually means scripts or a wall.
    pub(crate) thin_content: bool,
    /// Why this is not the whole document, when it is not: `max_body_bytes`
    /// (the body was cut at the limit), `parse_time` (the parse stopped
    /// before its end) or `extract_size` (what is extracted reached the most an
    /// extraction holds). Null for a whole one. Read what the first two say
    /// of the page as said of its first part: `thin_content` and
    /// `word_count` count what was read.
    #[serde(default)]
    pub(crate) truncated: Option<TruncatedField>,
}

/// What was extracted, as the API returns it; null for what was stored in
/// a shape this release does not know.
fn extract_of(stored: Option<&Value>) -> Option<ExtractView> {
    serde_json::from_value(stored?.clone()).ok()
}

/// The answer to a fetch that is not finished: `202`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub(crate) struct FetchAccepted {
    /// The request's id.
    #[schema(value_type = String, format = Uuid)]
    pub(crate) id: RequestId,
    /// Always `running`.
    pub(crate) state: ResultState,
    /// The job that carries the fetch on: `GET /v1/jobs/{id}` says where
    /// it stands (it may be `paused`, for a site or for its persona), and
    /// `POST /v1/jobs/{id}/cancel` stops it. Null for a result that is
    /// asked for while a job's item is still being fetched.
    #[schema(value_type = Option<String>, format = Uuid)]
    pub(crate) job_id: Option<uuid::Uuid>,
    /// Where the result will be: `GET` it until it is `finished`.
    #[schema(example = "/v1/results/0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8e")]
    pub(crate) result: String,
    /// As in the answer to a fetch that ended in time; absent when there is
    /// nothing to say, and from `GET /v1/results/{id}`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) advisories: Vec<Advisory>,
}

impl FetchAccepted {
    pub(crate) fn running(id: RequestId) -> Self {
        Self {
            id,
            state: ResultState::Running,
            job_id: None,
            result: format!("/v1/results/{id}"),
            advisories: Vec::new(),
        }
    }

    /// A fetch that a job carries on.
    pub(crate) fn carried(id: RequestId, job: kage_core::ids::JobId) -> Self {
        Self {
            job_id: Some(job.as_uuid()),
            ..Self::running(id)
        }
    }
}

/// Who is looking at a result.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Viewer<'a> {
    /// The key.
    pub(crate) key: ApiKeyId,
    /// Whether the key has the `admin` scope.
    pub(crate) admin: bool,
    /// Makes the handles.
    pub(crate) handles: &'a Handles,
}

impl Viewer<'_> {
    /// A persona's name for this viewer.
    pub(crate) fn name(&self, persona: PersonaId) -> String {
        if self.admin {
            persona.to_string()
        } else {
            self.handles.of(self.key, persona)
        }
    }

    pub(crate) fn persona(&self, summary: &PersonaSummary) -> PersonaView {
        PersonaView {
            id: self.name(summary.id),
            engine: summary.engine.into(),
            claimed_os: summary.claimed_os.into(),
            country: summary.country.map(|country| country.to_string()),
        }
    }

    fn attempt(&self, attempt: &Attempt) -> AttemptView {
        AttemptView {
            n: attempt.n,
            render: attempt.render.into(),
            outcome: attempt.outcome.into(),
            status: attempt.status,
            total_ms: attempt.timing.total_ms,
            persona: attempt.persona_id.map(|persona| self.name(persona)),
            engine: attempt.engine.map(Into::into),
            exit: attempt.exit.map(Into::into),
            reason: attempt.reason.clone(),
            truncated: attempt.truncated,
            seed: attempt
                .seed
                .filter(|_| self.admin)
                .map(|seed| seed.to_string()),
        }
    }
}

/// The file a browser saved instead of showing a page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub(crate) struct DownloadView {
    /// The name the browser would save it under, at most 255 characters: the
    /// one the site gives it, else the last part of its address, else one of
    /// the browser's own. Not to be trusted as a path. Null when the browser
    /// named none.
    pub(crate) file_name: Option<String>,
}

/// One part a request asked for and its result does not have.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub(crate) struct MissingView {
    /// The part: `dom_html`, `raw_body`, `screenshot` or `pdf`; `extract`
    /// where the document could not be read; `xhr` where Kage could not store
    /// the body of an answer to the page's scripts.
    pub(crate) what: String,
    /// Why, a stable name. `no_document`: the site answered with a file or
    /// with no content, so there was no page to read, picture or print.
    /// `unreadable`: the page did not let itself be read or pictured, or Kage
    /// failed to read what `extract` is taken from.
    /// `not_kept`: the browser no longer held the body, it is too large to be
    /// read, or Kage could not store the part.
    /// `print_unavailable`: the browser could not print the page.
    /// `timeout`: the time of the request was over before the body was read.
    /// `download_held`: the browser held the file back for a person to
    /// decide on.
    pub(crate) reason: String,
}

/// The bodies of a result, when they are at hand.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Bodies {
    /// The document.
    pub(crate) dom_html: Option<String>,
    /// The raw body, when it is text.
    pub(crate) raw_body: Option<String>,
}

fn headers_of(headers: &[Header]) -> Vec<HeaderView> {
    headers
        .iter()
        .map(|header| HeaderView {
            name: header.name.clone(),
            value: header.value.clone(),
        })
        .collect()
}

/// The artifacts of a result by kind. The bodies of XHR responses are
/// named by the responses themselves.
fn artifacts_of(artifacts: &[ArtifactRef]) -> BTreeMap<String, String> {
    let mut by_kind = BTreeMap::new();
    for artifact in artifacts {
        if artifact.kind != ArtifactKind::XhrBody {
            by_kind
                .entry(artifact.kind.as_str().to_owned())
                .or_insert_with(|| artifact_handle(artifact.id));
        }
    }
    by_kind
}

/// The stored XHR document as the API returns it: the ids of body
/// artifacts in the API's spelling.
fn xhr_of(stored: Option<&Value>) -> Option<XhrView> {
    let stored = stored?;
    let mut responses: Vec<Value> = stored
        .get("responses")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for response in &mut responses {
        let handle = response
            .get("body_artifact")
            .and_then(Value::as_str)
            .and_then(parse_artifact)
            .map(artifact_handle);
        if let (Some(handle), Some(object)) = (handle, response.as_object_mut()) {
            object.insert("body_artifact".to_owned(), Value::String(handle));
        }
    }
    Some(XhrView {
        responses,
        dropped: stored.get("dropped").and_then(Value::as_u64).unwrap_or(0),
    })
}

/// The bodies a page holds in memory.
fn bodies_of_page(page: &PageResult) -> Bodies {
    // The body is read in the encoding a browser takes for it, as the http
    // path's and a stored result's are (F100): the sidecar sends bytes that
    // happen to be UTF-8 as text and others as base64, which says nothing
    // of what the page declared. Text a browser had already read has a byte
    // order mark in front, which wins over that (F565).
    let content_types: Vec<&str> = page
        .headers
        .iter()
        .filter(|header| header.name.eq_ignore_ascii_case("content-type"))
        .map(|header| header.value.as_str())
        .collect();
    let content_type = kage_http::content_type::of_lines(&content_types);
    let content_type = content_type.as_deref();
    // The page's address is the detector's hint for an undeclared body
    // (F160).
    let loaded_from = url::Url::parse(&page.final_url).ok();
    let raw_body = page.raw_body.as_ref().and_then(|body| match body.encoding {
        // A body cut at its limit ends at its last whole character, as a
        // stored one does.
        BodyEncoding::Utf8 => kage_http::charset::text_of_cut_from(
            loaded_from.as_ref(),
            content_type,
            body.data.as_bytes(),
            body.truncated,
        ),
        BodyEncoding::Base64 => {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(body.data.as_bytes())
                .ok()?;
            kage_http::charset::text_of_cut_from(
                loaded_from.as_ref(),
                content_type,
                &bytes,
                body.truncated,
            )
        }
    });
    Bodies {
        dom_html: page.dom_html.clone(),
        raw_body,
    }
}

/// The pacing a result keeps, as the API shows it.
fn pacing_of(kept: &PacingApplied) -> PacingView {
    PacingView {
        applied: kept.applied.clone(),
        request_ignored: kept.request_ignored,
        waited_ms: kept.waited_ms,
    }
}

/// What a result keeps of the persona's behavior, as the API shows it.
/// `seed` is the seed of the attempt it was drawn from.
fn behavior_of(kept: &BehaviorDone, seed: Option<Seed>, viewer: &Viewer<'_>) -> BehaviorView {
    BehaviorView {
        applied: if kept.from_request {
            BehaviorSource::Request
        } else {
            BehaviorSource::Policy
        },
        request_ignored: kept.request_ignored,
        scroll_depth: kept.scroll_depth,
        scroll_reached: kept.scroll_reached,
        scroll_ended_by: kept
            .scroll_ended_by
            .as_deref()
            .and_then(ScrollEndField::named),
        patience_ms: kept.patience_ms,
        dwell_ms: kept.dwell_ms,
        moves: kept.moves,
        notches: kept.notches,
        consent: kept.consent.as_ref().and_then(consent_of),
        seed: seed.filter(|_| viewer.admin).map(|seed| seed.to_string()),
    }
}

/// The browser's log a result keeps, as the API shows it.
fn console_of(kept: &[ConsoleEntry]) -> Vec<ConsoleView> {
    kept.iter()
        .map(|entry| ConsoleView {
            level: entry.level.clone(),
            source: entry.source.clone(),
            text: entry.text.clone(),
            url: entry.url.clone(),
        })
        .collect()
}

/// What a result says of the visit besides the page: the same for the
/// answer of a fetch and for the stored result.
struct VisitViews {
    pacing: Option<PacingView>,
    behavior: Option<BehaviorView>,
    console: Option<Vec<ConsoleView>>,
    side_effects: Vec<String>,
    download: Option<DownloadView>,
    missing: Vec<MissingView>,
    capture_notes: Vec<CaptureNoteView>,
}

fn visit_of(
    kept: &Visit,
    attempts: &[Attempt],
    include: &Included,
    viewer: &Viewer<'_>,
) -> VisitViews {
    // The behavior on a page was drawn from the seed of its attempt, the
    // last one. An answer from the cache has no attempt of its own.
    let seed = attempts.last().and_then(|attempt| attempt.seed);
    VisitViews {
        pacing: kept.pacing.as_ref().map(pacing_of),
        behavior: kept
            .behavior
            .as_ref()
            .map(|kept| behavior_of(kept, seed, viewer)),
        console: kept
            .console
            .as_deref()
            .filter(|_| include.has(Include::Console))
            .map(console_of),
        side_effects: kept.side_effects.clone(),
        download: kept.download.as_ref().map(|file| DownloadView {
            file_name: file.file_name.clone(),
        }),
        // The document is captured for an extraction as well: what the
        // caller did not ask for is not missing.
        missing: kept
            .missing
            .iter()
            .filter(|part| match part.what.as_str() {
                "dom_html" => include.has(Include::Dom),
                "raw_body" => {
                    include.has(Include::Raw)
                        || (include.has(Include::Dom) && kept.download.is_some())
                }
                "screenshot" => include.has(Include::Screenshot),
                "pdf" => include.has(Include::Pdf),
                _ => true,
            })
            .map(|part| MissingView {
                what: part.what.clone(),
                reason: part.reason.clone(),
            })
            .collect(),
        capture_notes: kept
            .capture_notes
            .iter()
            .map(|note| CaptureNoteView {
                capture: note.capture.clone(),
                kind: note.kind.clone(),
                message: note.message.clone(),
            })
            .collect(),
    }
}

/// The document and body of a fetch the pipeline just made, as text: a
/// large body is decoded off the async threads. The report is handed back.
pub(crate) async fn bodies_of_report(report: Box<FetchReport>) -> (Box<FetchReport>, Bodies) {
    let last = report.last.as_ref();
    let fetched = last.and_then(|last| last.fetched.as_deref());
    let sent = last
        .and_then(|last| last.page.as_deref())
        .and_then(|page| page.raw_body.as_ref());
    let bytes =
        fetched.map_or(0, |fetched| fetched.body.len()) + sent.map_or(0, |body| body.data.len());
    kage_http::aside::read(bytes, move || {
        let bodies = read_bodies(&report);
        (report, bodies)
    })
    .await
}

/// The bodies of [`bodies_of_report`].
fn read_bodies(report: &FetchReport) -> Bodies {
    let last = report.last.as_ref();
    let page = last.and_then(|last| last.page.as_deref());
    let fetched = last.and_then(|last| last.fetched.as_deref());
    // Nothing read from a hop the guard refused is returned (spec §19).
    let readable = report.outcome != Outcome::SsrfDenied;
    let mut bodies = page
        .filter(|_| readable)
        .map(bodies_of_page)
        .unwrap_or_default();
    if let Some(fetched) = fetched.filter(|_| readable) {
        // Read in the encoding a browser would take for it (F100).
        // A body cut at `max_body_bytes` ends at its last whole character
        // (QA round three's extract-08).
        bodies.raw_body = kage_http::charset::text_of_cut_from(
            Some(&fetched.final_url),
            fetched.content_type().as_deref(),
            &fetched.body,
            fetched.truncated,
        );
    }
    bodies
}

/// The result of a fetch the pipeline just made, with the bodies that
/// [`bodies_of_report`] read of it.
pub(crate) fn from_report(
    report: &FetchReport,
    bodies: Bodies,
    level: Level,
    include: &Included,
    session: Option<&str>,
    viewer: &Viewer<'_>,
) -> FetchResult {
    let last = report.last.as_ref();
    let fetched = last.and_then(|last| last.fetched.as_deref());
    // A file stands where the document would (F225).
    let wants_raw = include.has(Include::Raw)
        || (include.has(Include::Dom) && (fetched.is_some() || report.visit.download.is_some()));
    let mut visit = visit_of(&report.visit, &report.attempts, include, viewer);
    let dom_html = bodies.dom_html.filter(|_| include.has(Include::Dom));
    let raw_body = bodies.raw_body.filter(|_| wants_raw);
    // What could not be stored is still at hand here: only the stored
    // result lacks it (F673).
    visit.missing.retain(|part| match part.what.as_str() {
        "dom_html" => dom_html.is_none(),
        "raw_body" => raw_body.is_none(),
        _ => true,
    });
    FetchResult {
        id: report.request,
        state: ResultState::Finished,
        outcome: report.outcome.into(),
        reason: report.reason.clone(),
        retry_at: report.retry_at,
        level: Some(u64::from(level.number())),
        status: last.and_then(|last| last.status),
        final_url: last.and_then(|last| last.final_url.clone()),
        redirects: last.map_or_else(Vec::new, |last| last.redirects.clone()),
        headers: include
            .has(Include::Headers)
            .then(|| headers_of(&report.headers)),
        dom_html,
        raw_body,
        truncated: last.is_some_and(kage_scheduler::AttemptOutput::body_cut),
        extract: extract_of(report.extract.as_ref()).filter(|_| include.has(Include::Extract)),
        xhr: xhr_of(report.xhr.as_ref()),
        console: visit.console,
        artifacts: artifacts_of(&report.artifacts),
        download: visit.download,
        missing: visit.missing,
        side_effects: visit.side_effects,
        capture_notes: visit.capture_notes,
        // As the attempt has it and the stored result shows it: one that
        // failed measured nothing itself (F627).
        timing: report
            .attempts
            .last()
            .map(|attempt| attempt.timing.into())
            .unwrap_or_default(),
        persona: report
            .persona
            .as_ref()
            .map(|summary| viewer.persona(summary)),
        attempts: report
            .attempts
            .iter()
            .map(|attempt| viewer.attempt(attempt))
            .collect(),
        block: report.block.as_ref().map(BlockView::from),
        pacing: visit.pacing,
        behavior: visit.behavior,
        session_id: session.map(str::to_owned),
        cached: false,
        cached_at: None,
        created_at: crate::stored(report.finished_at),
        advisories: Vec::new(),
    }
}

/// The result of a fetch as it was stored. `bodies` are the stored
/// document and body, read by the caller when the request asked for them.
pub(crate) fn from_stored(
    (record, level): (&FetchRecord, Option<Level>),
    attempts: &[Attempt],
    bodies: Bodies,
    include: &Included,
    session: Option<&str>,
    viewer: &Viewer<'_>,
) -> FetchResult {
    let last = attempts.last();
    // A result served from the cache has no attempts of its own: its level
    // says which path got the page, as the attempt does for the one that
    // filled it.
    let on_http = last.map_or_else(
        || level.is_some_and(|level| level.render() == Render::Http),
        |attempt| attempt.render == Render::Http,
    );
    let wants_raw = include.has(Include::Raw)
        || (include.has(Include::Dom) && (on_http || record.visit.download.is_some()));
    let visit = visit_of(&record.visit, attempts, include, viewer);
    FetchResult {
        id: record.request_id,
        state: ResultState::Finished,
        outcome: record.outcome.into(),
        reason: record.reason.clone(),
        retry_at: record.visit.retry_at,
        level: level.map(|level| u64::from(level.number())),
        status: record.status,
        final_url: record.final_url.clone(),
        redirects: record.redirects.clone(),
        headers: include
            .has(Include::Headers)
            .then(|| headers_of(&record.headers)),
        dom_html: bodies.dom_html.filter(|_| include.has(Include::Dom)),
        raw_body: bodies.raw_body.filter(|_| wants_raw),
        truncated: record.truncated,
        extract: extract_of(record.extract.as_ref()).filter(|_| include.has(Include::Extract)),
        xhr: xhr_of(record.xhr.as_ref()),
        console: visit.console,
        artifacts: artifacts_of(&record.artifacts),
        download: visit.download,
        missing: visit.missing,
        side_effects: visit.side_effects,
        capture_notes: visit.capture_notes,
        timing: last
            .map(|attempt| attempt.timing.into())
            .unwrap_or_default(),
        persona: record
            .persona
            .as_ref()
            .map(|summary| viewer.persona(summary)),
        attempts: attempts
            .iter()
            .map(|attempt| viewer.attempt(attempt))
            .collect(),
        block: record.block.as_ref().map(BlockView::from),
        pacing: visit.pacing,
        behavior: visit.behavior,
        session_id: session.map(str::to_owned),
        cached: record.cached,
        cached_at: record.cached_at,
        // As the store keeps it: a result served from the cache was made
        // just now and must say what a read of it says later (F134).
        created_at: crate::stored(record.created_at),
        advisories: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use kage_core::domain::{ArtifactKind, ArtifactRef};
    use kage_core::ids::{ApiKeyId, ArtifactId, PersonaId, RequestId};
    use serde_json::json;

    use super::{
        ARTIFACT_PREFIX, ExtractView, FetchAccepted, Viewer, artifact_handle, artifacts_of,
        extract_of, parse_artifact, xhr_of,
    };
    use crate::handle::Handles;

    /// F89: what a result keeps of a consent dialog is shown with its
    /// names, and a record the API cannot read is left out, never shown
    /// half.
    #[test]
    fn a_consent_dialog_is_shown_as_the_result_kept_it() {
        use kage_core::domain::ConsentDone;

        use super::{ConsentAnswerField, ConsentOutcomeField, consent_of};

        let kept = |outcome: &str, platform: Option<&str>, asked: &str, answered: Option<&str>| {
            ConsentDone {
                outcome: outcome.to_owned(),
                platform: platform.map(str::to_owned),
                asked: asked.to_owned(),
                answered: answered.map(str::to_owned),
                layer: Some(1),
            }
        };
        let answered =
            consent_of(&kept("answered", Some("didomi"), "accept", Some("accept"))).unwrap();
        assert_eq!(
            serde_json::to_value(&answered).unwrap(),
            json!({ "outcome": "answered", "platform": "didomi", "asked": "accept", "answered": "accept", "layer": 1 })
        );
        // The settings layer is said; a layer no sidecar reports is not.
        let second = ConsentDone {
            layer: Some(2),
            ..kept("answered", Some("onetrust"), "reject", Some("reject"))
        };
        assert_eq!(consent_of(&second).unwrap().layer, Some(2));
        let odd = ConsentDone {
            layer: Some(7),
            ..kept("no_control", None, "reject", None)
        };
        assert_eq!(consent_of(&odd).unwrap().layer, None);
        for (outcome, field) in [
            ("not_seen", ConsentOutcomeField::NotSeen),
            ("no_control", ConsentOutcomeField::NoControl),
            ("not_on_control", ConsentOutcomeField::NotOnControl),
            ("still_shown", ConsentOutcomeField::StillShown),
        ] {
            let view = consent_of(&kept(outcome, None, "reject", None)).unwrap();
            assert_eq!(
                (view.outcome, view.asked, view.answered),
                (field, ConsentAnswerField::Reject, None)
            );
            assert_eq!(serde_json::to_value(&view).unwrap()["outcome"], outcome);
        }
        assert!(consent_of(&kept("maybe", None, "reject", None)).is_none());
        assert!(consent_of(&kept("answered", None, "later", None)).is_none());
        assert!(consent_of(&kept("answered", None, "reject", Some("later"))).is_none());
    }

    #[test]
    fn an_artifact_id_is_written_with_a_prefix_and_read_with_or_without_it() {
        let id = ArtifactId::new();

        let handle = artifact_handle(id);

        assert!(handle.starts_with(ARTIFACT_PREFIX));
        assert_eq!(handle.len(), 4 + 32);
        assert_eq!(parse_artifact(&handle), Some(id));
        assert_eq!(parse_artifact(&id.to_string()), Some(id));
        assert_eq!(parse_artifact("art_nope"), None);
        assert_eq!(parse_artifact(""), None);
    }

    #[test]
    fn a_persona_is_a_handle_to_a_consumer_and_its_id_to_an_admin() {
        let handles = Handles::new(&[3; 32]);
        let key = ApiKeyId::new();
        let persona = PersonaId::new();
        let consumer = Viewer {
            key,
            admin: false,
            handles: &handles,
        };
        let admin = Viewer {
            key,
            admin: true,
            handles: &handles,
        };

        assert_eq!(consumer.name(persona), handles.of(key, persona));
        assert!(consumer.name(persona).starts_with("p_"));
        assert_eq!(admin.name(persona), persona.to_string());
    }

    #[test]
    fn artifacts_are_listed_by_kind_and_xhr_bodies_by_their_responses() {
        let (dom, shot, body) = (ArtifactId::new(), ArtifactId::new(), ArtifactId::new());
        let artifacts = [
            ArtifactRef {
                kind: ArtifactKind::DomHtml,
                id: dom,
            },
            ArtifactRef {
                kind: ArtifactKind::XhrBody,
                id: body,
            },
            ArtifactRef {
                kind: ArtifactKind::Screenshot,
                id: shot,
            },
        ];

        let by_kind = artifacts_of(&artifacts);

        assert_eq!(by_kind.len(), 2);
        assert_eq!(by_kind["dom_html"], artifact_handle(dom));
        assert_eq!(by_kind["screenshot"], artifact_handle(shot));

        let stored = json!({
            "responses": [
                { "url": "https://example.org/api/a", "status": 200, "body": "{}" },
                { "url": "https://example.org/api/b", "status": 200, "body_artifact": body },
            ],
            "dropped": 3,
        });
        let view = xhr_of(Some(&stored)).unwrap();
        assert_eq!(view.dropped, 3);
        assert_eq!(view.responses[0]["body"], "{}");
        assert_eq!(view.responses[1]["body_artifact"], artifact_handle(body));
        assert!(xhr_of(None).is_none());
    }

    #[test]
    fn what_was_extracted_is_returned_as_it_was_stored() {
        // Everything the extraction writes has a place in the view, and
        // nothing is lost on the way: a field added to one and not to the
        // other fails here.
        let document = kage_extract::Document::parse(
            "<html lang=\"en\"><head><title>A page</title>\
             <meta name=\"description\" content=\"About it.\">\
             <meta property=\"og:title\" content=\"A page, shared\">\
             <meta name=\"twitter:card\" content=\"summary\">\
             <link rel=\"canonical\" href=\"/a\">\
             <script type=\"application/ld+json\">{\"@type\":\"Article\",\
             \"datePublished\":\"2026-10-01T08:00:00+02:00\"}</script></head>\
             <body><article><h1 id=\"top\">A page</h1><p>Some words about it, and \
             <a rel=\"nofollow\" href=\"https://other.example/b\">a link</a>.</p>\
             </article></body></html>",
            &url::Url::parse("https://example.org/a?x=1").unwrap(),
        );
        let extract = kage_extract::extract(&document, &kage_extract::Options::default());
        let stored = serde_json::to_value(&extract).unwrap();

        let view: ExtractView = extract_of(Some(&stored)).unwrap();

        assert_eq!(serde_json::to_value(&view).unwrap(), stored);
        assert_eq!(view.title.as_deref(), Some("A page"));
        for why in [
            kage_extract::Truncated::MaxBodyBytes,
            kage_extract::Truncated::ParseTime,
            kage_extract::Truncated::ExtractSize,
        ] {
            let mut cut = extract.clone();
            cut.truncated = Some(why);
            let stored = serde_json::to_value(&cut).unwrap();
            let view = extract_of(Some(&stored)).unwrap();
            assert_eq!(serde_json::to_value(&view).unwrap(), stored);
        }
        assert_eq!(view.canonical.as_deref(), Some("https://example.org/a"));
        assert_eq!(view.published_at.as_deref(), Some("2026-10-01T06:00:00Z"));
        assert_eq!(view.opengraph["og:title"], ["A page, shared"]);
        assert_eq!(view.headings[0].id.as_deref(), Some("top"));
        let links = view.links.unwrap();
        assert_eq!(links[0].url, "https://other.example/b");
        assert!(!links[0].same_site);
        assert_eq!(links[0].rel, ["nofollow"]);
        assert!(view.thin_content);
        // Nothing stored, or something this release cannot read: null.
        assert!(extract_of(None).is_none());
        assert!(extract_of(Some(&json!({ "title": "x" }))).is_none());
    }

    #[test]
    fn a_fetch_under_way_says_where_its_result_will_be() {
        let id = RequestId::new();

        let accepted = serde_json::to_value(FetchAccepted::running(id)).unwrap();

        assert_eq!(
            accepted,
            json!({
                "id": id,
                "state": "running",
                "job_id": null,
                "result": format!("/v1/results/{id}"),
            })
        );
    }
}
