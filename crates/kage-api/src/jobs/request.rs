//! What `POST /v1/jobs` takes (spec §16.6), and what it is checked for.
//!
//! A **batch** is a list of fetches. Each item is a [`FetchRequest`] and
//! is checked by the code that checks a synchronous fetch, so an item is
//! refused for what a fetch would be refused for, with the same code and
//! the item's position. What the items share is given once as `defaults`,
//! the level among it: every item ends with one (`level_required`).
//!
//! A **flow** is a script of steps one persona performs in its browser
//! (spec §10.5). It starts with a `goto`; every page it is sent to passes
//! the SSRF guard before the job is accepted, and meets the policy of its
//! own site as a fetch of that address would (F101): a site's `min_level`
//! refuses the flow at acceptance; a step done by the browser's driver
//! instead of the persona's hands (`human: false`) is refused unless the
//! policy of the site whose page it acts on allows it.
//!
//! A **crawl** is a site read from its seeds along its links; what it
//! takes and what it is checked for is in [`super::crawl`].
//!
//! A job is accepted whole or not at all: nothing is stored for a job one
//! of whose items is refused.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::time::Duration;

use kage_browser::contract::{CaptureOptions, FlowAction};
use kage_core::config::{Config, MAX_ATTEMPT_TIMEOUT};
use kage_core::domain::{Level, RequestRecord};
use kage_core::ids::ApiKeyId;
use kage_core::pacing::PacingProfiles;
use kage_core::policy::{DomainPolicies, PolicySet};
use kage_core::schedule::queue::Priority;
use kage_scheduler::{FetchOrder, FlowPlan, Keep};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use url::Url;
use utoipa::openapi::RefOr;
use utoipa::openapi::schema::Schema;
use utoipa::{PartialSchema, ToSchema};

use super::crawl::CrawlJob;
use crate::advisory::Advisory;
use crate::error::{ApiError, ApiResult, ErrorCode};
use crate::extract::typed_value;
use crate::fetch::request::{
    ExtractField, FetchRequest, Include, PacingField, PdfField, PersonaHints, Planned,
    ScreenshotField, XhrField, check_header_names, is_credential, level_of, pacing_of, plan,
    url_refused,
};
use crate::fetch::terms::{CacheUse, check_level, settle};
use crate::resolve::{HostResolver, guard};
use crate::schema::FreeForm;

/// Most steps a flow may have: the contract's own limit.
pub(crate) const MAX_FLOW_STEPS: usize = 100;

/// The whole time a flow may take when it does not say: three minutes.
pub(crate) const DEFAULT_FLOW_TIMEOUT: Duration = Duration::from_secs(180);

/// The shortest secret a webhook may be signed with, in bytes.
pub(crate) const MIN_WEBHOOK_SECRET: usize = 16;

/// The longest secret a webhook may be signed with, in bytes.
pub(crate) const MAX_WEBHOOK_SECRET: usize = 256;

/// The longest `Idempotency-Key`.
pub(crate) const MAX_IDEMPOTENCY_KEY: usize = 255;

/// Where a job's events are posted (spec §16.6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct WebhookField {
    /// The receiver: an `http` or `https` URL whose origin the operator
    /// listed in `webhooks.allowed_origins`
    /// (`webhook_origin_not_allowed` otherwise). Kage posts from its own
    /// address, follows no redirect, and shows of this URL only the host
    /// afterwards.
    #[schema(example = "https://hooks.example.org/kage")]
    pub(crate) url: String,
    /// The secret every delivery is signed with: 16 to 256 bytes. Kept
    /// encrypted and never returned. `X-Kage-Signature` is `sha256=` and
    /// the hexadecimal HMAC-SHA-256 of `<X-Kage-Timestamp>.<body>` under
    /// it.
    #[schema(min_length = 16, max_length = 256)]
    pub(crate) secret: String,
    /// Post `job.progress` whenever this many more items are over. A batch
    /// or a flow posts none for its last item; the job's end event follows
    /// instead. Left out: only the end of the job is reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(minimum = 1)]
    pub(crate) progress_every: Option<u32>,
}

/// One item of a batch: a fetch request whose fields may come from the
/// batch's `defaults`, its `level` among them, and whose session is the
/// job's (F707). Only its schema is a type
/// of its own: an item is checked as the fetch request it becomes.
#[derive(Debug, Clone, Copy)]
pub(crate) struct BatchItem;

impl PartialSchema for BatchItem {
    fn schema() -> RefOr<Schema> {
        let mut schema = <FetchRequest as PartialSchema>::schema();
        if let RefOr::T(Schema::Object(object)) = &mut schema {
            object.required.retain(|name| name != "level");
            object.properties.remove("session_id");
            object.description = Some(
                "A fetch request as an item of a batch: whatever it leaves out comes from the \
                 batch's defaults, the level among it; every item ends with one \
                 (level_required). A session is the job's: session_id stands beside the \
                 items, never in one."
                    .to_owned(),
            );
        }
        schema
    }
}

impl ToSchema for BatchItem {
    fn name() -> Cow<'static, str> {
        Cow::Borrowed("BatchItem")
    }

    fn schemas(schemas: &mut Vec<(String, RefOr<Schema>)>) {
        schemas.push((FetchRequest::name().into_owned(), FetchRequest::schema()));
        <FetchRequest as ToSchema>::schemas(schemas);
    }
}

/// A batch: pages fetched one after another the way a visitor reads them.
///
/// Per site a batch has one visitor: one persona reads its pages of that
/// site in the order given, in sittings, with the pauses a person makes,
/// and comes back after its breaks; another persona takes over only when
/// that one cannot go on (it was blocked there, reached its daily cap, or
/// is gone). A site therefore sees one household reading, not a list being
/// dealt out to several addresses. That costs time: under the `human`
/// pacing about an hour for 50 pages of one site and a day for 300, which
/// is the daily cap of one persona, and a batch that meets the night ends
/// in the morning. `visitors` trades that for speed (about 20 minutes for
/// 50 pages with three), and a faster `pacing` does where the policy does
/// not lock it. Sites of one batch are independent and are read side by
/// side.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({
    "type": "batch",
    "urls": ["https://example.org/listing?page=1", "https://example.org/listing?page=2"],
    "defaults": { "level": 3, "include": ["dom", "headers"], "behavior": { "scroll_depth": 0.3, "dwell_ms": 3000 } },
    "webhook": { "url": "https://hooks.example.org/kage", "secret": "a secret of sixteen bytes or more", "progress_every": 10 }
}))]
pub(crate) struct BatchJob {
    /// Pages fetched as `defaults` says, in this order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schema(example = json!(["https://example.org/listing?page=1"]))]
    pub(crate) urls: Vec<String>,
    /// Pages that differ from `defaults`: each a fetch request of its own,
    /// with whatever it sets taking the place of the default. They come
    /// after `urls`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schema(value_type = Vec<BatchItem>)]
    pub(crate) items: Vec<Value>,
    /// What every item is fetched with unless it says otherwise: any field
    /// of a fetch request but `url` and `session_id`. An item that names
    /// no `level` takes the default's, and one of the two must name it
    /// (`level_required`). A caller's `Cookie` and `Authorization` are not
    /// taken in a job, which would have to keep them until the item runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<FreeForm>)]
    pub(crate) defaults: Option<Map<String, Value>>,
    /// How many personas read one site for the batch at a time; 1 unless
    /// said, at most the `domain_concurrency` of the pacing in force for
    /// the site (3 under `human`). More is refused, not reduced. Under
    /// the pool each reads from an address of its own, so more visitors
    /// read more in a day without one address reading more than a person
    /// does. Under `egress.mode: direct` every persona has the host's one
    /// address: more visitors are more pages from it. With a `session_id`
    /// no more than 1: a session is one persona.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(minimum = 1, example = 1)]
    pub(crate) visitors: Option<u32>,
    /// An open session of this key: every item is fetched by the
    /// session's persona and by no other, with a fetch's rules (the
    /// `sessions` scope, `session_not_found`, `session_persona_conflict`).
    /// The job counts as use of the session while it is worked; one that
    /// is `paused` does not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(max_length = 64, pattern = "^[A-Za-z0-9_.-]{1,64}$")]
    pub(crate) session_id: Option<String>,
    /// Where the job's events are posted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) webhook: Option<WebhookField>,
}

/// Load a page. The first step of every flow. The browser loads it as an
/// address typed: there is no `human` to choose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct GotoStep {
    /// The page: an `http` or `https` URL that passes the SSRF guard.
    pub(crate) url: String,
    /// The step's own budget in milliseconds; 30000 unless said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(minimum = 100, maximum = 300_000)]
    pub(crate) timeout_ms: Option<u64>,
}

/// A step that acts on one element: `click` or `hover`. The persona waits,
/// for as long as the step has time, until the element shows and nothing lies
/// over it; the step fails otherwise, and nothing was pressed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TargetStep {
    /// The CSS selector of the element.
    #[schema(min_length = 1, max_length = 1000)]
    pub(crate) selector: String,
    /// False: done by the browser's driver instead of the persona's mouse
    /// and keyboard, which a page can tell apart. Refused
    /// (`driver_input_denied`) unless the policy of the site whose page it
    /// acts on, the site of the last `goto` before it, has
    /// `driver_input: true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) human: Option<bool>,
    /// The step's own budget in milliseconds; 30000 unless said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(minimum = 100, maximum = 300_000)]
    pub(crate) timeout_ms: Option<u64>,
}

/// Type text into an element. The step fails, with nothing typed, where
/// that takes no text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TypeStep {
    /// The CSS selector of the input.
    #[schema(min_length = 1, max_length = 1000)]
    pub(crate) selector: String,
    /// The text. A date or a time is typed in the order of the persona's
    /// country, without the signs between: `24122026` in Germany, `12242026`
    /// in the United States; `0915`, or `0915a` on a clock of twelve hours.
    #[schema(max_length = 10_000)]
    pub(crate) text: String,
    /// See `click`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) human: Option<bool>,
    /// The step's own budget in milliseconds; 30000 unless said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(minimum = 100, maximum = 300_000)]
    pub(crate) timeout_ms: Option<u64>,
}

/// Press one key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PressStep {
    /// The key as `KeyboardEvent.key` names it, for example `Enter`. With
    /// `human: false` also a combination, for example `Control+A`. Refused
    /// (`validation_failed`) are the keys the browser takes for itself: `F1`,
    /// `F3`, `F6`, `F7`, `F10`, `F11`, `F12` and `ContextMenu`, whatever is
    /// held with them, `Alt` with nothing after it, and `Tab` with `Control`.
    #[schema(min_length = 1, max_length = 40)]
    pub(crate) key: String,
    /// See `click`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) human: Option<bool>,
    /// The step's own budget in milliseconds; 30000 unless said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(minimum = 100, maximum = 300_000)]
    pub(crate) timeout_ms: Option<u64>,
}

/// Scroll the page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ScrollStep {
    /// Where to end, as a share of the document's height: 0 is the top, 1 the end.
    /// The page is scrolled down or up to it; where the document stands still and
    /// the page scrolls in a box that fills its window, that box is.
    #[schema(minimum = 0, maximum = 1)]
    pub(crate) depth: f64,
    /// See `click`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) human: Option<bool>,
    /// The step's own budget in milliseconds; 30000 unless said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(minimum = 100, maximum = 300_000)]
    pub(crate) timeout_ms: Option<u64>,
}

/// Wait for one condition: exactly one of the four is given. A step that
/// only reads: there is no `human` to choose.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct WaitForStep {
    /// Until this CSS selector matches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(min_length = 1, max_length = 1000)]
    pub(crate) selector: Option<String>,
    /// Until the page's address matches this pattern: `**` is anything,
    /// `*` anything but a `/`, everything else is itself. An address longer
    /// than a `goto` may name matches none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(max_length = 2000)]
    pub(crate) url: Option<String>,
    /// Until no request of the page ran for half a second, counted from the
    /// start of the step: it never takes less. A request runs until it
    /// failed or its answer came to its end. One the site leaves unanswered
    /// (a long poll), or answers without an end (a stream), runs all the
    /// time, and the step fails when its time is up: wait for a `selector`
    /// there. Not counted are web sockets, event streams, video and sound,
    /// and beacons. In Chrome an answer with `Cache-Control: no-store` to a
    /// `fetch` counts for at most five seconds after it began, as Chrome does
    /// not say whether the page reads it: where such an answer takes longer,
    /// wait for a `selector` too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) network_idle: Option<bool>,
    /// For this long, in milliseconds. The step succeeds only when all of
    /// it was waited: a wait longer than the step's `timeout_ms`, or than
    /// what is left of the flow's `timeout_ms`, fails the step at once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(maximum = 120_000)]
    pub(crate) ms: Option<u64>,
    /// The step's own budget in milliseconds; 30000 unless said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(minimum = 100, maximum = 300_000)]
    pub(crate) timeout_ms: Option<u64>,
}

/// Choose an option of a select element. The step fails where the option is
/// disabled or hidden, and where the select has another one afterwards.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SelectStep {
    /// The CSS selector of the select element.
    #[schema(min_length = 1, max_length = 1000)]
    pub(crate) selector: String,
    /// The value of the option. Of a list where several can be chosen it is
    /// the only one chosen afterwards.
    #[schema(max_length = 1000)]
    pub(crate) value: String,
    /// See `click`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) human: Option<bool>,
    /// The step's own budget in milliseconds; 30000 unless said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(minimum = 100, maximum = 300_000)]
    pub(crate) timeout_ms: Option<u64>,
}

/// Go back one page in the tab's history.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct BackStep {
    /// See `click`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) human: Option<bool>,
    /// The step's own budget in milliseconds; 30000 unless said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(minimum = 100, maximum = 300_000)]
    pub(crate) timeout_ms: Option<u64>,
}

/// Capture the page as it is at this point of the flow.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExtractStep {
    /// What to capture: `dom`, `raw`, `headers`, `extract`, `xhr`,
    /// `console`. `dom` and `headers` unless said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) include: Option<Vec<Include>>,
    /// Which responses of the page's scripts are kept; with `xhr`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) xhr: Option<XhrField>,
    /// What is extracted from the page as it is at this point; with
    /// `extract`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) extract: Option<ExtractField>,
    /// The step's own budget in milliseconds; 30000 unless said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(minimum = 100, maximum = 300_000)]
    pub(crate) timeout_ms: Option<u64>,
}

/// Take a screenshot at this point of the flow.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ScreenshotStep {
    /// How it is taken.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) options: Option<ScreenshotField>,
    /// The step's own budget in milliseconds; 30000 unless said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(minimum = 100, maximum = 300_000)]
    pub(crate) timeout_ms: Option<u64>,
}

/// Print a PDF at this point of the flow.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PdfStep {
    /// How it is printed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) options: Option<PdfField>,
    /// The step's own budget in milliseconds; 30000 unless said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(minimum = 100, maximum = 300_000)]
    pub(crate) timeout_ms: Option<u64>,
}

/// End the flow unless a condition holds: exactly one of the two is given.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AssertStep {
    /// This CSS selector must match an element.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(min_length = 1, max_length = 1000)]
    pub(crate) selector: Option<String>,
    /// The page's text must contain this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(max_length = 2000)]
    pub(crate) text_contains: Option<String>,
    /// The step's own budget in milliseconds; 30000 unless said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(minimum = 100, maximum = 300_000)]
    pub(crate) timeout_ms: Option<u64>,
}

/// One step of a flow, chosen by `action` (spec §10.5).
///
/// The steps that touch the page (`click`, `type`, `press`, `scroll`,
/// `select`, `hover`, `back`) are done with the persona's own mouse and
/// keyboard. The first step that fails ends the flow.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "action", rename_all = "snake_case")]
pub(crate) enum FlowStepField {
    /// Load a page.
    Goto(GotoStep),
    /// Click an element.
    Click(TargetStep),
    /// Type text into an element.
    Type(TypeStep),
    /// Press one key.
    Press(PressStep),
    /// Scroll the page.
    Scroll(ScrollStep),
    /// Wait for a condition.
    WaitFor(WaitForStep),
    /// Choose an option of a select element.
    Select(SelectStep),
    /// Move the pointer over an element.
    Hover(TargetStep),
    /// Go back one page.
    Back(BackStep),
    /// Capture the page.
    Extract(ExtractStep),
    /// Take a screenshot.
    Screenshot(ScreenshotStep),
    /// Print a PDF.
    Pdf(PdfStep),
    /// End the flow unless a condition holds.
    Assert(AssertStep),
}

impl FlowStepField {
    /// Whether the step acts: it does what a visit of a page does not do by
    /// itself (ADR 0026). The sidecar asks before the first of them.
    const fn acts(&self) -> bool {
        match self {
            Self::Click(_) | Self::Type(_) | Self::Press(_) | Self::Select(_) => true,
            Self::Goto(_)
            | Self::Back(_)
            | Self::Scroll(_)
            | Self::Hover(_)
            | Self::WaitFor(_)
            | Self::Extract(_)
            | Self::Screenshot(_)
            | Self::Pdf(_)
            | Self::Assert(_) => false,
        }
    }

    const fn timeout_ms(&self) -> Option<u64> {
        match self {
            Self::Goto(step) => step.timeout_ms,
            Self::Click(step) | Self::Hover(step) => step.timeout_ms,
            Self::Type(step) => step.timeout_ms,
            Self::Press(step) => step.timeout_ms,
            Self::Scroll(step) => step.timeout_ms,
            Self::WaitFor(step) => step.timeout_ms,
            Self::Select(step) => step.timeout_ms,
            Self::Back(step) => step.timeout_ms,
            Self::Extract(step) => step.timeout_ms,
            Self::Screenshot(step) => step.timeout_ms,
            Self::Pdf(step) => step.timeout_ms,
            Self::Assert(step) => step.timeout_ms,
        }
    }

    /// Whether the step asks to be done by the driver.
    const fn by_driver(&self) -> bool {
        let human = match self {
            Self::Click(step) | Self::Hover(step) => step.human,
            Self::Type(step) => step.human,
            Self::Press(step) => step.human,
            Self::Scroll(step) => step.human,
            Self::Select(step) => step.human,
            Self::Back(step) => step.human,
            Self::Goto(_)
            | Self::WaitFor(_)
            | Self::Extract(_)
            | Self::Screenshot(_)
            | Self::Pdf(_)
            | Self::Assert(_) => None,
        };
        matches!(human, Some(false))
    }
}

/// What a flow may change of how its persona behaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct FlowBehaviorField {
    /// The median of the time the persona stays on a page after arriving
    /// there, before the next step, in milliseconds. Left out: the
    /// persona's own. Never below the policy's `min_dwell` (2 s unless
    /// set), and ignored where the policy locks behavior. A flow always
    /// dwells after it arrives and always pauses between its actions:
    /// nothing turns that off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(maximum = 60_000)]
    pub(crate) dwell_ms: Option<u64>,
    /// Now and then type a neighbouring key, notice, delete and retype.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) typos: Option<bool>,
}

/// A flow: a script of steps one persona performs in its browser, as one
/// visit, at level 2 or 3.
///
/// The persona arrives by a typed navigation, stays on every page it comes
/// to for a while with its pointer moving, and pauses between its actions
/// as a person does, so a flow takes longer than its steps: plan about ten
/// seconds for every page it visits. Every `goto` meets the policy of its
/// own site as a fetch of that address would: its floor (`min_level`, at
/// acceptance), its breaker, its pacing and its hours. A flow whose page turns
/// out to be a wall is a blocked attempt, booked to the site that showed the
/// wall: the persona leaves, and another one runs the flow again from its
/// first step, inside the policy's retry budget (never in a session), unless
/// it had clicked, typed, pressed a key or selected (`flow_acted`). A step
/// that fails on a page that is no wall is the script's failure and is not
/// retried. The job's items are the steps, in order, and one last item for the
/// page the flow ended on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({
    "type": "flow",
    "level": 3,
    "actions": [
        { "action": "goto", "url": "https://example.org/" },
        { "action": "click", "selector": "#next" },
        { "action": "wait_for", "selector": "#items" },
        { "action": "extract", "include": ["dom"] }
    ],
    "include": ["dom", "headers"]
}))]
pub(crate) struct FlowJob {
    /// The camouflage level (spec §25), required: 2 or 3, since a flow is a
    /// browser's. At 2 the persona's idle hand rests while it dwells and
    /// its dwell is the policy's `min_dwell` drawn upward; `behavior` is
    /// level 3's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(required = true, value_type = u8, minimum = 2, maximum = 3, example = 3)]
    pub(crate) level: Option<u64>,
    /// The steps, at most 100. The first is a `goto`.
    #[schema(min_items = 1, max_items = 100)]
    pub(crate) actions: Vec<FlowStepField>,
    /// What is returned and kept of the page the flow ends on: `dom` and
    /// `headers` unless said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) include: Option<Vec<Include>>,
    /// How the last page's screenshot is taken; with `include:
    /// ["screenshot"]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) screenshot: Option<ScreenshotField>,
    /// How the last page's PDF is printed; with `include: ["pdf"]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pdf: Option<PdfField>,
    /// Which responses of the last page's scripts are kept; with
    /// `include: ["xhr"]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) xhr: Option<XhrField>,
    /// What is extracted from the last page; with `include: ["extract"]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) extract: Option<ExtractField>,
    /// Which personas the flow would have.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) persona: Option<PersonaHints>,
    /// An open session of this key: its persona runs the flow, and no
    /// other; a flow in a session is not run again by itself, whatever ended
    /// it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(max_length = 64, pattern = "^[A-Za-z0-9_.-]{1,64}$")]
    pub(crate) session_id: Option<String>,
    /// The pacing of the persona's arrival at the flow's site; ignored
    /// where the policy locks it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pacing: Option<PacingField>,
    /// What the flow may change of how its persona behaves; at level 3.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) behavior: Option<FlowBehaviorField>,
    /// The whole time one run of the flow may take, in milliseconds:
    /// 180000 unless said, at least 15000, at most 300000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(minimum = 15_000, maximum = 300_000)]
    pub(crate) timeout_ms: Option<u64>,
    /// How often the flow is run again by another persona after a block or
    /// another failure that may be tried again. Default: the policy's (2).
    /// In a session it is not, whatever is said here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(maximum = 10)]
    pub(crate) max_retries: Option<u32>,
    /// The largest body and document kept, in bytes. The operator's
    /// limit (`http.max_body_bytes`, 10 MB unless set) caps it: a flow may
    /// ask for less, never for more. Kage may not recognise a block page
    /// that this cuts where a step captures a page, or with `raw` in
    /// `include`; any other last page is judged before it is cut.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(minimum = 1, maximum = 100_000_000)]
    pub(crate) max_body_bytes: Option<u64>,
    /// Where the job's events are posted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) webhook: Option<WebhookField>,
}

/// A job, chosen by `type`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum JobRequest {
    /// Pages fetched one after another.
    Batch(BatchJob),
    /// A script of steps in one browser.
    Flow(Box<FlowJob>),
    /// A site read from its seeds along its links.
    Crawl(Box<CrawlJob>),
}

impl JobRequest {
    /// The job's webhook, when it names one.
    pub(crate) const fn webhook(&self) -> Option<&WebhookField> {
        match self {
            Self::Batch(batch) => batch.webhook.as_ref(),
            Self::Flow(flow) => flow.webhook.as_ref(),
            Self::Crawl(crawl) => crawl.webhook.as_ref(),
        }
    }

    /// The session the job names.
    pub(crate) fn session_id(&self) -> Option<&str> {
        match self {
            Self::Batch(batch) => batch.session_id.as_deref(),
            Self::Flow(flow) => flow.session_id.as_deref(),
            Self::Crawl(crawl) => crawl.session_id.as_deref(),
        }
    }

    /// How many items the job would add to its key's, read from the request
    /// alone, before anything of it is checked: never more than a job may
    /// have, so that a key with room for as many is told by the job's own
    /// check that it has too many, not that the key has.
    pub(crate) fn asked_items(&self, config: &Config) -> usize {
        let most = usize::try_from(config.jobs.max_items).unwrap_or(usize::MAX);
        let asked = match self {
            Self::Batch(batch) => batch.urls.len().saturating_add(batch.items.len()),
            // Its steps, and the page it ends on.
            Self::Flow(flow) => flow.actions.len().saturating_add(1),
            Self::Crawl(crawl) => {
                usize::try_from(super::crawl::asked_pages(crawl, config)).unwrap_or(usize::MAX)
            }
        };
        asked.min(most)
    }
}

/// The name of a job's types, as a refusal lists them.
const JOB_TYPES: &str = "batch, flow or crawl";

/// Reads a job from the body `POST /v1/jobs` was sent with, naming the
/// member a refusal is about (`field`), the step of a flow (`step`) and
/// the item of a batch (`item`) as the checks after it do (F115).
///
/// The job's `type` chooses the struct the rest is read as, so that the
/// path of a refusal reaches into it: an internally tagged enum would read
/// the members into a buffer first and lose the path.
///
/// # Errors
///
/// `validation_failed` naming the member.
pub(crate) fn parse_job(body: &Value) -> ApiResult<JobRequest> {
    let Value::Object(members) = body else {
        return Err(ApiError::new(
            ErrorCode::ValidationFailed,
            "a job is an object with a type",
        ));
    };
    let kind = match members.get("type") {
        Some(Value::String(kind)) => kind.as_str(),
        Some(_) => {
            return Err(ApiError::field(
                "type",
                format!("type: the job's type is a name: {JOB_TYPES}"),
            ));
        }
        None => {
            return Err(ApiError::field(
                "type",
                format!("type: missing; a job is a {JOB_TYPES}"),
            ));
        }
    };
    let mut rest = members.clone();
    rest.remove("type");
    let rest = Value::Object(rest);
    match kind {
        "batch" => typed_value(rest).map(JobRequest::Batch),
        "flow" => {
            match steps_read_alone(&rest).and_then(|()| typed_value::<FlowJob>(rest.clone())) {
                Ok(flow) => Ok(JobRequest::Flow(Box::new(flow))),
                Err(error) => Err(step_refused(error, &rest)),
            }
        }
        "crawl" => typed_value(rest).map(|crawl| JobRequest::Crawl(Box::new(crawl))),
        other => Err(ApiError::field(
            "type",
            format!("type: unknown type {other:?}; a job is a {JOB_TYPES}"),
        )),
    }
}

/// Every step of a flow is an object, and is read alone as the struct its
/// action names before the flow is read. A step is an internally tagged
/// enum, which serde reads into a buffer first: from an array as well (the
/// action first, then the members by their order), and so are the objects
/// inside it (a screenshot's `options`, an extract's `xhr` and `extract`).
/// The reader of [`typed_value`] cannot see into that buffer; read alone,
/// each struct of the step is an object or a refusal naming its member
/// (QA round three api-01).
fn steps_read_alone(flow: &Value) -> ApiResult<()> {
    let Some(steps) = flow.get("actions").and_then(Value::as_array) else {
        return Ok(());
    };
    for (index, step) in steps.iter().enumerate() {
        let Value::Object(members) = step else {
            let field = format!("actions[{index}]");
            return Err(at_step(
                ApiError::field(
                    &field,
                    format!("{field}: a step is an object with an action"),
                ),
                index,
            ));
        };
        read_step(index, members)?;
    }
    Ok(())
}

/// A refusal of a step's member, named from the flow: `actions[2].options`,
/// with `step`.
fn named_in_step(index: usize, error: &ApiError) -> ApiError {
    let member = error
        .problem()
        .extensions
        .get("field")
        .and_then(Value::as_str)
        .map_or_else(
            || format!("actions[{index}]"),
            |member| format!("actions[{index}].{member}"),
        );
    let detail = error.detail().to_owned();
    let detail = detail
        .split_once(": ")
        .filter(|(path, _)| !path.contains(' '))
        .map_or(detail.as_str(), |(_, said)| said)
        .to_owned();
    at_step(
        ApiError::field(&member, format!("{member}: {detail}")),
        index,
    )
}

/// Reads one step as the struct its action names.
///
/// # Errors
///
/// `validation_failed` naming the step's member, as [`named_in_step`] does.
fn read_step(index: usize, members: &Map<String, Value>) -> ApiResult<()> {
    let action = match members.get("action") {
        Some(Value::String(action)) => action.clone(),
        _ => {
            return Err(named_in_step(
                index,
                &ApiError::field("action", "action: missing, or not the name of an action"),
            ));
        }
    };
    let mut rest = members.clone();
    rest.remove("action");
    let rest = Value::Object(rest);
    let read = match action.as_str() {
        "goto" => typed_value::<GotoStep>(rest).map(drop),
        "click" | "hover" => typed_value::<TargetStep>(rest).map(drop),
        "type" => typed_value::<TypeStep>(rest).map(drop),
        "press" => typed_value::<PressStep>(rest).map(drop),
        "scroll" => typed_value::<ScrollStep>(rest).map(drop),
        "wait_for" => typed_value::<WaitForStep>(rest).map(drop),
        "select" => typed_value::<SelectStep>(rest).map(drop),
        "back" => typed_value::<BackStep>(rest).map(drop),
        "extract" => typed_value::<ExtractStep>(rest).map(drop),
        "screenshot" => typed_value::<ScreenshotStep>(rest).map(drop),
        "pdf" => typed_value::<PdfStep>(rest).map(drop),
        "assert" => typed_value::<AssertStep>(rest).map(drop),
        unknown => Err(ApiError::field(
            "action",
            format!("action: unknown action {unknown:?}"),
        )),
    };
    read.map_err(|refusal| named_in_step(index, &refusal))
}

/// The step a path into a flow is about: `actions[2]...` is step 2.
fn step_of(field: &str) -> Option<usize> {
    let rest = field.strip_prefix("actions[")?;
    let (index, _) = rest.split_once(']')?;
    index.parse().ok()
}

/// A refusal of a flow that is about one of its steps names the step, and
/// the member of the step where one is to blame. A step is an internally
/// tagged enum whose members are read into a buffer first, so the path of
/// the refusal ends at the step; the step is read again here as the struct
/// its action names, which reaches the member.
fn step_refused(error: ApiError, flow: &Value) -> ApiError {
    let field = error
        .problem()
        .extensions
        .get("field")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let Some(index) = field.as_deref().and_then(step_of) else {
        return error;
    };
    let Value::Object(members) = &flow["actions"][index] else {
        return at_step(error, index);
    };
    match read_step(index, members) {
        Err(refusal) => refusal,
        // The step reads alone: what is wrong is in the step as a whole.
        Ok(()) => at_step(error, index),
    }
}

/// Where a member of a batch's item came from: the item's own list
/// (`items[1].timeout_ms`), its URL (`urls[0]`), or the batch's
/// `defaults` (`defaults.timeout_ms`).
fn batch_field(batch: &BatchJob, index: usize, item: &Map<String, Value>, member: &str) -> String {
    let first = member.split(['.', '[']).next().unwrap_or(member);
    if index < batch.urls.len() {
        if first == "url" {
            return format!("urls[{index}]");
        }
    } else if item.contains_key(first) {
        return format!("items[{}].{member}", index - batch.urls.len());
    }
    if batch
        .defaults
        .as_ref()
        .is_some_and(|defaults| defaults.contains_key(first))
    {
        return format!("defaults.{member}");
    }
    member.to_owned()
}

/// Reads an item of a batch as the fetch it is, naming where the member a
/// refusal is about was written.
fn batch_request(
    batch: &BatchJob,
    index: usize,
    item: &Map<String, Value>,
    input: Value,
) -> ApiResult<FetchRequest> {
    typed_value::<FetchRequest>(input).map_err(|error| {
        let named = named_where(error, |member| batch_field(batch, index, item, member));
        at_item(named, index)
    })
}

/// A refusal of a member of a fetch, under the name `field` makes of the
/// member's own: where it was written.
fn named_where(error: ApiError, field: impl FnOnce(&str) -> String) -> ApiError {
    let problem = error.problem();
    let member = problem.extensions.get("field").and_then(Value::as_str);
    let Some(member) = member.map(str::to_owned) else {
        return error;
    };
    let field = field(&member);
    let detail = error
        .detail()
        .strip_prefix(&format!("{member}: "))
        .unwrap_or(error.detail());
    ApiError::field(&field, format!("{field}: {detail}"))
}

/// Reads a batch's defaults by themselves, as those of a fetch: a member that
/// no fetch takes is refused also where every item has a value of its own for
/// it, and none speaks for the default then.
fn check_default_members(defaults: &Map<String, Value>) -> ApiResult<()> {
    let mut alone = defaults.clone();
    alone.insert("url".to_owned(), json!("https://example.org/"));
    typed_value::<FetchRequest>(Value::Object(alone))
        .map(drop)
        .map_err(|error| named_where(error, |member| format!("defaults.{member}")))
}

/// What the checks of a job need of the server.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Checks<'a> {
    /// The configuration in force.
    pub(crate) config: &'a Config,
    /// The policies in force.
    pub(crate) policies: &'a PolicySet,
    /// The host-side lookup of the guard, when it is on.
    pub(crate) resolver: Option<&'a HostResolver>,
    /// The key the job is for: whose entries of the response cache its
    /// pages read and fill.
    pub(crate) key: ApiKeyId,
}

impl Checks<'_> {
    fn pacing(&self) -> &PacingProfiles {
        &self.policies.pacing
    }

    fn domains(&self) -> &DomainPolicies {
        &self.policies.domains
    }
}

/// One item of a batch that passed every check.
#[derive(Debug, Clone)]
pub(crate) struct PlannedItem {
    /// The fetch request as it is stored: complete, with the defaults in
    /// it.
    pub(crate) input: Value,
    /// The site the item belongs to: the host of its URL.
    pub(crate) site: String,
    /// The request as the pipeline takes it.
    pub(crate) planned: Planned,
}

/// A refusal that names the item it is about.
fn at_item(error: ApiError, index: usize) -> ApiError {
    error.with("item", u64::try_from(index).unwrap_or(u64::MAX))
}

/// The complete fetch request of one item: the defaults with what the item
/// sets in their place, and the job's session.
fn merged(
    defaults: Option<&Map<String, Value>>,
    item: Map<String, Value>,
    session: Option<&str>,
) -> Value {
    let mut request = defaults.cloned().unwrap_or_default();
    for (name, value) in item {
        request.insert(name, value);
    }
    if let Some(session) = session {
        request.insert("session_id".to_owned(), json!(session));
    }
    Value::Object(request)
}

/// A caller's credential in a job, which Kage would have to hold.
fn credential_refused(name: &str) -> ApiError {
    ApiError::new(
        ErrorCode::HeaderDenied,
        format!(
            "the header {name:?} is the caller's own credential, and a job keeps its items until \
             they run: Kage holds no credential. Send the request with POST /v1/fetch"
        ),
    )
    .with("header", name)
}

/// Checks the headers of a batch's defaults by themselves: they are kept
/// with the job also where every item has headers of its own, and no item
/// speaks for them then (F513).
fn check_default_headers(defaults: &Map<String, Value>) -> ApiResult<()> {
    let Some(headers) = defaults.get("headers") else {
        return Ok(());
    };
    let headers: BTreeMap<String, String> = typed_value(headers.clone())
        .map_err(|error| ApiError::field("defaults.headers", error.detail().to_owned()))?;
    if let Some(name) = headers.keys().find(|name| is_credential(name)) {
        return Err(credential_refused(name));
    }
    check_header_names(headers.keys())
}

/// Refuses more than one visitor of a batch or a crawl in a session, which is
/// one persona (F709). For a job that is asked for: one that was accepted
/// before runs with the session's persona.
pub(super) fn check_visitors_in_session(
    visitors: Option<u32>,
    session: Option<&str>,
) -> ApiResult<()> {
    if session.is_some() && visitors.is_some_and(|visitors| visitors > 1) {
        return Err(ApiError::field(
            "visitors",
            "a session is one persona, which reads every page: leave visitors out, or \
             session_id",
        )
        .with("maximum", 1_u32));
    }
    Ok(())
}

/// Checks the items of a batch, each as the fetch it is.
///
/// # Errors
///
/// The first refusal, with the position of its item as `item`.
// One batch, checked item by item from top to bottom.
#[allow(clippy::too_many_lines)]
pub(crate) async fn plan_batch(
    batch: &BatchJob,
    checks: Checks<'_>,
) -> ApiResult<Vec<PlannedItem>> {
    let most = usize::try_from(checks.config.jobs.max_items).unwrap_or(usize::MAX);
    let count = batch.urls.len() + batch.items.len();
    if count == 0 {
        return Err(ApiError::field(
            "urls",
            "a batch has at least one item: give urls, items, or both",
        ));
    }
    if count > most {
        return Err(ApiError::field(
            "urls",
            format!("a job has at most {most} items (jobs.max_items); this one has {count}"),
        )
        .with("maximum", u64::try_from(most).unwrap_or(u64::MAX)));
    }
    if let Some(defaults) = &batch.defaults {
        for field in ["url", "session_id"] {
            if defaults.contains_key(field) {
                return Err(ApiError::field(
                    &format!("defaults.{field}"),
                    format!("{field} is not a default: it is the item's, or the job's"),
                ));
            }
        }
        check_default_headers(defaults)?;
    }
    let from_urls = batch.urls.iter().map(|url| {
        let mut item = Map::new();
        item.insert("url".to_owned(), json!(url));
        Ok(item)
    });
    let from_items = batch.items.iter().map(|item| match item {
        Value::Object(item) if item.contains_key("session_id") => Err(ApiError::field(
            "session_id",
            "a session is the job's, not an item's: name it once, beside the items",
        )),
        Value::Object(item) => Ok(item.clone()),
        _ => Err(ApiError::field("items", "an item is a fetch request")),
    });

    let mut planned = Vec::with_capacity(count);
    for (index, item) in from_urls.chain(from_items).enumerate() {
        let item = item.map_err(|error| at_item(error, index))?;
        let input = merged(
            batch.defaults.as_ref(),
            item.clone(),
            batch.session_id.as_deref(),
        );
        let request = batch_request(batch, index, &item, input)?;
        let mut one = plan(&request, checks.pacing()).map_err(|error| at_item(error, index))?;
        if let Some(name) = request.headers.keys().find(|name| is_credential(name)) {
            // Only a fetch the caller waits for may carry one: Kage holds
            // no caller's credential, and a job keeps its items.
            return Err(at_item(credential_refused(name), index));
        }
        if one.level == Level::Plain && batch.visitors.is_some() {
            return Err(at_item(
                ApiError::field(
                    "visitors",
                    "visitors are personas, and level 0 has none: leave visitors out",
                ),
                index,
            ));
        }
        settle(
            &mut one,
            &request,
            checks.config,
            checks.policies,
            checks.key,
            CacheUse::ReadAndFill,
        )
        .map_err(|error| at_item(error, index))?;
        guard(&one.order.url, &checks.config.ssrf(), checks.resolver)
            .await
            .map_err(|denial| at_item(url_refused(&denial), index))?;
        let site = one
            .order
            .url
            .host_str()
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        // As it is stored: what was accepted, whole, in one spelling.
        let input = serde_json::to_value(&request).map_err(|error| ApiError::internal(&error))?;
        planned.push(PlannedItem {
            input,
            site,
            planned: one,
        });
    }
    // After the items, whose refusals of a default name the item as well.
    if let Some(defaults) = &batch.defaults {
        check_default_members(defaults)?;
    }

    let visitors = batch.visitors.unwrap_or(1);
    if visitors == 0 {
        return Err(ApiError::field("visitors", "at least 1"));
    }
    check_visitors_in_session(batch.visitors, batch.session_id.as_deref())?;
    if visitors > 1 {
        for (index, item) in planned.iter().enumerate() {
            let policy = checks.domains().resolve(&item.site);
            let pacing = policy
                .pacing_for(item.planned.order.pacing.as_ref(), checks.pacing())
                .map_err(|error| {
                    at_item(
                        ApiError::new(ErrorCode::InvalidPacing, error.to_string()),
                        index,
                    )
                })?;
            let most = pacing.profile.domain_concurrency;
            if visitors > most {
                return Err(ApiError::field(
                    "visitors",
                    format!(
                        "{} takes at most {most} visitors at a time under the pacing in force \
                         for it; ask for no more, or for a pacing that allows more where the \
                         policy does not lock it",
                        item.site
                    ),
                )
                .with("maximum", most)
                .with("site", item.site.as_str()));
            }
        }
    }
    Ok(planned)
}

/// What a capturing step of a flow keeps of the page it captured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct StepKeep {
    /// Which bodies are stored.
    pub(crate) keep: Keep,
    /// What is extracted from the document.
    pub(crate) extract: Option<kage_extract::Options>,
}

/// A flow that passed every check.
#[derive(Debug, Clone)]
pub(crate) struct PlannedFlow {
    /// The order: a browser attempt at the first page, with the flow in it.
    pub(crate) planned: Planned,
    /// What each capturing step keeps, by the step's position.
    pub(crate) keeps: Vec<Option<StepKeep>>,
    /// The site the flow starts on.
    pub(crate) site: String,
}

/// A refusal that names the step it is about.
fn at_step(error: ApiError, index: usize) -> ApiError {
    error.with("step", u64::try_from(index).unwrap_or(u64::MAX))
}

fn step_field(index: usize, field: &str, detail: impl Into<String>) -> ApiError {
    at_step(
        ApiError::field(&format!("actions[{index}].{field}"), detail),
        index,
    )
}

/// Keys the browser takes for itself, whatever is held with them.
const BROWSER_KEYS: [&str; 8] = ["F1", "F3", "F6", "F7", "F10", "F11", "F12", "ContextMenu"];

/// Whether a key, or a combination as the driver writes it (`Control+A`),
/// goes to the browser instead of the page: one of [`BROWSER_KEYS`], `Alt`
/// with nothing after it, which opens the browser's menu, or `Tab` with
/// `Control`, which goes through its tabs. The sidecar's contract refuses
/// the same (`isBrowserKey`).
fn is_browser_key(key: &str) -> bool {
    let is_control = |name: &str| {
        matches!(
            name,
            "Control" | "ControlLeft" | "ControlRight" | "ControlOrMeta"
        )
    };
    let last = key.rsplit('+').next().unwrap_or(key);
    key.split('+').any(|name| BROWSER_KEYS.contains(&name))
        || matches!(last, "Alt" | "AltLeft" | "AltRight")
        || (key.split('+').any(|name| name == "Tab") && key.split('+').any(is_control))
}

fn check_selector(index: usize, selector: &str) -> ApiResult<()> {
    if selector.is_empty() || selector.len() > 1000 {
        return Err(step_field(
            index,
            "selector",
            "a selector of 1 to 1000 characters",
        ));
    }
    Ok(())
}

/// What a capturing step captures and keeps, checked by the code that
/// checks a fetch's `include`.
fn capture_of(
    index: usize,
    (start, level): (&str, Level),
    fields: Value,
    checks: Checks<'_>,
) -> ApiResult<(CaptureOptions, StepKeep)> {
    let mut request = Map::new();
    request.insert("url".to_owned(), json!(start));
    request.insert("level".to_owned(), json!(level.number()));
    if let Value::Object(fields) = fields {
        request.extend(fields);
    }
    let request: FetchRequest =
        typed_value(Value::Object(request)).map_err(|error| at_step(error, index))?;
    let mut planned = plan(&request, checks.pacing()).map_err(|error| at_step(error, index))?;
    // What counts as thin is the configuration's.
    settle(
        &mut planned,
        &request,
        checks.config,
        checks.policies,
        checks.key,
        CacheUse::Nothing,
    )
    .map_err(|error| at_step(error, index))?;
    let kept = StepKeep {
        keep: planned.order.keep,
        extract: planned.order.extract,
    };
    Ok((planned.order.capture, kept))
}

/// The steps as the sidecar takes them, with what each capturing step
/// keeps.
// One arm per kind of step, thirteen of them.
#[allow(clippy::too_many_lines)]
async fn steps_of(
    flow: &FlowJob,
    start: (&str, Level),
    checks: Checks<'_>,
) -> ApiResult<(Vec<FlowAction>, Vec<Option<StepKeep>>)> {
    let mut actions = Vec::with_capacity(flow.actions.len());
    let mut keeps = Vec::with_capacity(flow.actions.len());
    for (index, step) in flow.actions.iter().enumerate() {
        if step
            .timeout_ms()
            .is_some_and(|timeout| !(100..=300_000).contains(&timeout))
        {
            return Err(step_field(index, "timeout_ms", "between 100 and 300000"));
        }
        let timeout_ms = step.timeout_ms();
        let mut keep = None;
        let action = match step {
            FlowStepField::Goto(goto) => {
                let url = Url::parse(&goto.url)
                    .ok()
                    .filter(|_| goto.url.len() <= crate::fetch::request::MAX_URL_BYTES)
                    .ok_or_else(|| {
                        at_step(
                            ApiError::new(ErrorCode::InvalidUrl, "the URL does not parse")
                                .with("field", format!("actions[{index}].url")),
                            index,
                        )
                    })?;
                guard(&url, &checks.config.ssrf(), checks.resolver)
                    .await
                    .map_err(|denial| {
                        at_step(
                            url_refused(&denial).with("field", format!("actions[{index}].url")),
                            index,
                        )
                    })?;
                FlowAction::Goto {
                    human: None,
                    timeout_ms,
                    url: url.to_string(),
                }
            }
            FlowStepField::Click(target) => {
                check_selector(index, &target.selector)?;
                FlowAction::Click {
                    human: target.human,
                    selector: target.selector.clone(),
                    timeout_ms,
                }
            }
            FlowStepField::Hover(target) => {
                check_selector(index, &target.selector)?;
                FlowAction::Hover {
                    human: target.human,
                    selector: target.selector.clone(),
                    timeout_ms,
                }
            }
            FlowStepField::Type(typed) => {
                check_selector(index, &typed.selector)?;
                if typed.text.len() > 10_000 {
                    return Err(step_field(index, "text", "at most 10000 characters"));
                }
                FlowAction::Type {
                    human: typed.human,
                    selector: typed.selector.clone(),
                    text: typed.text.clone(),
                    timeout_ms,
                }
            }
            FlowStepField::Press(press) => {
                if press.key.is_empty() || press.key.len() > 40 {
                    return Err(step_field(index, "key", "a key name of 1 to 40 characters"));
                }
                if is_browser_key(&press.key) {
                    return Err(step_field(
                        index,
                        "key",
                        "the browser takes this key for itself: a flow presses the keys a page hears",
                    ));
                }
                FlowAction::Press {
                    human: press.human,
                    key: press.key.clone(),
                    timeout_ms,
                }
            }
            FlowStepField::Scroll(scroll) => {
                if !(0.0..=1.0).contains(&scroll.depth) {
                    return Err(step_field(index, "depth", "between 0 and 1"));
                }
                FlowAction::Scroll {
                    depth: scroll.depth,
                    human: scroll.human,
                    timeout_ms,
                }
            }
            FlowStepField::WaitFor(wait) => {
                let given = [
                    wait.selector.is_some(),
                    wait.url.is_some(),
                    wait.network_idle == Some(true),
                    wait.ms.is_some(),
                ]
                .into_iter()
                .filter(|given| *given)
                .count();
                if given != 1 {
                    return Err(step_field(
                        index,
                        "selector",
                        "wait_for takes exactly one of selector, url, network_idle and ms",
                    ));
                }
                if let Some(selector) = &wait.selector {
                    check_selector(index, selector)?;
                }
                if wait.url.as_ref().is_some_and(|url| url.len() > 2000) {
                    return Err(step_field(index, "url", "at most 2000 characters"));
                }
                if wait.ms.is_some_and(|ms| ms > 120_000) {
                    return Err(step_field(index, "ms", "at most 120000"));
                }
                FlowAction::WaitFor {
                    human: None,
                    ms: wait.ms,
                    network_idle: wait.network_idle.filter(|idle| *idle),
                    selector: wait.selector.clone(),
                    timeout_ms,
                    url: wait.url.clone(),
                }
            }
            FlowStepField::Select(select) => {
                check_selector(index, &select.selector)?;
                if select.value.len() > 1000 {
                    return Err(step_field(index, "value", "at most 1000 characters"));
                }
                FlowAction::Select {
                    human: select.human,
                    selector: select.selector.clone(),
                    timeout_ms,
                    value: select.value.clone(),
                }
            }
            FlowStepField::Back(back) => FlowAction::Back {
                human: back.human,
                timeout_ms,
            },
            FlowStepField::Extract(extract) => {
                let include = extract
                    .include
                    .clone()
                    .unwrap_or_else(|| vec![Include::Dom, Include::Headers]);
                if include
                    .iter()
                    .any(|part| matches!(part, Include::Screenshot | Include::Pdf))
                {
                    return Err(step_field(
                        index,
                        "include",
                        "a screenshot and a PDF are steps of their own",
                    ));
                }
                let (capture, kept) = capture_of(
                    index,
                    start,
                    json!({ "include": include, "xhr": extract.xhr, "extract": extract.extract }),
                    checks,
                )?;
                keep = Some(kept);
                FlowAction::Extract {
                    capture,
                    human: None,
                    timeout_ms,
                }
            }
            FlowStepField::Screenshot(shot) => {
                let (capture, kept) = capture_of(
                    index,
                    start,
                    json!({ "include": ["screenshot"], "screenshot": shot.options }),
                    checks,
                )?;
                let Some(options) = capture.screenshot else {
                    return Err(at_step(
                        ApiError::internal(&"a screenshot step without options"),
                        index,
                    ));
                };
                keep = Some(kept);
                FlowAction::Screenshot {
                    human: None,
                    options,
                    timeout_ms,
                }
            }
            FlowStepField::Pdf(pdf) => {
                let (capture, kept) = capture_of(
                    index,
                    start,
                    json!({ "include": ["pdf"], "pdf": pdf.options }),
                    checks,
                )?;
                let Some(options) = capture.pdf else {
                    return Err(at_step(
                        ApiError::internal(&"a pdf step without options"),
                        index,
                    ));
                };
                keep = Some(kept);
                FlowAction::Pdf {
                    human: None,
                    options,
                    timeout_ms,
                }
            }
            FlowStepField::Assert(assert) => {
                if assert.selector.is_some() == assert.text_contains.is_some() {
                    return Err(step_field(
                        index,
                        "selector",
                        "assert takes exactly one of selector and text_contains",
                    ));
                }
                if let Some(selector) = &assert.selector {
                    check_selector(index, selector)?;
                }
                if assert
                    .text_contains
                    .as_ref()
                    .is_some_and(|text| text.len() > 2000)
                {
                    return Err(step_field(
                        index,
                        "text_contains",
                        "at most 2000 characters",
                    ));
                }
                FlowAction::Assert {
                    human: None,
                    selector: assert.selector.clone(),
                    text_contains: assert.text_contains.clone(),
                    timeout_ms,
                }
            }
        };
        actions.push(action);
        keeps.push(keep);
    }
    Ok((actions, keeps))
}

/// Checks a flow and turns it into the order of one browser attempt.
///
/// # Errors
///
/// The first refusal, with the position of its step as `step` when it is
/// about one.
pub(crate) async fn plan_flow(flow: &FlowJob, checks: Checks<'_>) -> ApiResult<PlannedFlow> {
    let level = flow_level(flow)?;
    if flow.actions.is_empty() || flow.actions.len() > MAX_FLOW_STEPS {
        return Err(ApiError::field(
            "actions",
            format!("a flow has 1 to {MAX_FLOW_STEPS} steps"),
        ));
    }
    let Some(FlowStepField::Goto(first)) = flow.actions.first() else {
        return Err(step_field(
            0,
            "action",
            "a flow starts with a goto: without one it would act on whatever page the browser \
             happens to show",
        ));
    };
    if flow
        .timeout_ms
        .is_some_and(|timeout| Duration::from_millis(timeout) > MAX_ATTEMPT_TIMEOUT)
    {
        return Err(ApiError::field(
            "timeout_ms",
            format!("at most {}", MAX_ATTEMPT_TIMEOUT.as_millis()),
        ));
    }
    let timeout = flow
        .timeout_ms
        .unwrap_or_else(|| u64::try_from(DEFAULT_FLOW_TIMEOUT.as_millis()).unwrap_or(u64::MAX));

    // Everything a flow shares with a fetch is checked as a fetch's: the
    // first page in a browser, with the flow's own include, hints, session,
    // pacing and limits.
    let mut request = Map::new();
    request.insert("url".to_owned(), json!(first.url));
    request.insert("level".to_owned(), json!(level.number()));
    request.insert("timeout_ms".to_owned(), json!(timeout));
    for (name, value) in [
        ("include", json!(flow.include)),
        ("screenshot", json!(flow.screenshot)),
        ("pdf", json!(flow.pdf)),
        ("xhr", json!(flow.xhr)),
        ("extract", json!(flow.extract)),
        ("persona", json!(flow.persona)),
        ("session_id", json!(flow.session_id)),
        ("pacing", json!(flow.pacing)),
        ("max_retries", json!(flow.max_retries)),
        ("max_body_bytes", json!(flow.max_body_bytes)),
        (
            "behavior",
            json!(
                flow.behavior
                    .and_then(|behavior| behavior.dwell_ms)
                    .map(|dwell_ms| json!({ "dwell_ms": dwell_ms }))
            ),
        ),
    ] {
        if !value.is_null() {
            request.insert(name.to_owned(), value);
        }
    }
    let request: FetchRequest = typed_value(Value::Object(request))?;
    let mut planned = plan(&request, checks.pacing())?;
    // A flow is a script in a browser: the cache knows nothing of it.
    settle(
        &mut planned,
        &request,
        checks.config,
        checks.policies,
        checks.key,
        CacheUse::Nothing,
    )?;
    // A flow in a session is its persona's alone: nobody else may run it
    // again, and the same persona does not walk into the same wall twice.
    // Nor after any other end: that is the caller's to say (D42, F584).
    if flow.session_id.is_some() {
        planned.order.max_retries = Some(0);
    }
    let site = planned
        .order
        .url
        .host_str()
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();

    let (actions, keeps) = steps_of(flow, (&first.url, level), checks).await?;
    sites_allow(flow, level, &site, checks)?;
    planned.order = FetchOrder {
        flow: Some(FlowPlan {
            actions,
            typos: flow
                .behavior
                .and_then(|behavior| behavior.typos)
                .unwrap_or(false),
        }),
        ..planned.order
    };
    Ok(PlannedFlow {
        planned,
        keeps,
        site,
    })
}

impl FlowJob {
    /// Whether a step of the flow acts.
    pub(crate) fn acts(&self) -> bool {
        self.actions.iter().any(FlowStepField::acts)
    }
}

/// What the ending of a flow's request needs of a flow that cannot be planned
/// any more (a policy refuses it now, a host has no address): the address
/// and the level of its request, the pacing its result names, and the pages
/// its steps name, whose sites were counted when its attempts began (F323,
/// F361). Nothing of it is run. A pacing profile that is gone is left out;
/// `None` when the request's address is none.
pub(crate) fn flow_as_stored(
    flow: &FlowJob,
    request: &RequestRecord,
    profiles: &PacingProfiles,
) -> Option<FetchOrder> {
    let url = Url::parse(&request.url).ok()?;
    let named = flow.actions.iter().filter_map(|step| match step {
        FlowStepField::Goto(goto) => Some(FlowAction::Goto {
            human: None,
            timeout_ms: None,
            url: goto.url.clone(),
        }),
        _ => None,
    });
    Some(FetchOrder {
        level: request.level,
        flow: Some(FlowPlan {
            actions: named.collect(),
            typos: false,
        }),
        pacing: pacing_of(flow.pacing.as_ref(), profiles).unwrap_or_default(),
        ..FetchOrder::get(url, Priority::Job)
    })
}

/// The level of a flow (spec §25): named, and a browser's; `behavior` is
/// level 3's.
fn flow_level(flow: &FlowJob) -> ApiResult<Level> {
    let level = level_of(flow.level, "level")?;
    if level.render() != kage_core::domain::Render::Browser {
        return Err(ApiError::field(
            "level",
            format!(
                "a flow is a script in a browser: level 2 or 3, not {}",
                level.number()
            ),
        ));
    }
    if level == Level::Fast && flow.behavior.is_some() {
        return Err(ApiError::field(
            "behavior",
            "a level-2 flow takes its steps and dwells the policy's own time with the hand at \
             rest; what a person's habits change is level 3's",
        ));
    }
    Ok(level)
}

/// Every page of a flow meets its own site's policy (F101): a `goto` is
/// refused (`level_below_policy`) when the flow's level is under the floor
/// of the site it goes to, and a step done by the browser's driver
/// (`driver_input_denied`) unless the policy of the site whose page it acts
/// on allows it: the site of the last `goto` before it.
fn sites_allow(flow: &FlowJob, level: Level, site: &str, checks: Checks<'_>) -> ApiResult<()> {
    let mut here = site.to_owned();
    for (index, step) in flow.actions.iter().enumerate() {
        if let FlowStepField::Goto(goto) = step {
            // The host in its normal form (F104), as the scheduler keys
            // the flow's later sites.
            if let Some(host) = Url::parse(&goto.url)
                .ok()
                .map(|url| kage_core::urlnorm::normal_url(&url).unwrap_or(url))
                .and_then(|url| url.host_str().map(str::to_ascii_lowercase))
            {
                here = host;
            }
            // A flow runs in a browser: no level 1, so no engine to narrow.
            check_level(
                level,
                &[],
                &checks.domains().resolve(&here),
                checks.config,
                &here,
            )
            .map_err(|error| {
                at_step(error.with("field", format!("actions[{index}].url")), index)
            })?;
            continue;
        }
        if step.by_driver() && !checks.domains().resolve(&here).driver_input {
            return Err(at_step(
                ApiError::new(
                    ErrorCode::DriverInputDenied,
                    format!(
                        "step {index} asks to be done by the browser's driver (human: false), \
                         which a page can tell from a person's input; the policy for {here} \
                         does not allow it. Leave human out, or have the operator set \
                         driver_input for the site"
                    ),
                )
                .with("field", format!("actions[{index}].human"))
                .with("site", here.as_str()),
                index,
            ));
        }
    }
    Ok(())
}

/// A webhook that passed every check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlannedWebhook {
    /// The receiver.
    pub(crate) url: Url,
    /// The receiver's origin, `scheme://host:port`.
    pub(crate) origin: String,
    /// The signing secret.
    pub(crate) secret: String,
    /// `job.progress` every so many items.
    pub(crate) progress_every: Option<u32>,
}

/// Checks a job's webhook: its receiver is one the operator listed, its
/// URL is one Kage may post to, its secret is long enough.
///
/// # Errors
///
/// `invalid_url`, `webhook_origin_not_allowed`, `ssrf_denied` or
/// `validation_failed`, each naming the field.
pub(crate) async fn plan_webhook(
    webhook: &WebhookField,
    checks: Checks<'_>,
) -> ApiResult<PlannedWebhook> {
    const FIELD: &str = "webhook.url";
    let invalid = |detail: &str| ApiError::new(ErrorCode::InvalidUrl, detail).with("field", FIELD);
    let url = Url::parse(&webhook.url).map_err(|_| invalid("the webhook URL does not parse"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(invalid("a webhook is posted over http or https"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(invalid("a webhook URL carries no credentials"));
    }
    let origin = kage_core::config::origin_of(&url)
        .filter(|_| url.port() != Some(0))
        .ok_or_else(|| invalid("the webhook URL has no host, or no port Kage could post to"))?;
    // A host with an empty label names no host (F104): refused before the
    // operator's lists are read, a private receiver's too.
    if let Err(empty) = kage_core::urlnorm::normal_url(&url) {
        return Err(ApiError::new(ErrorCode::SsrfDenied, empty.to_string()).with("field", FIELD));
    }
    let webhooks = &checks.config.webhooks;
    if !webhooks.allows(&url) {
        return Err(ApiError::new(
            ErrorCode::WebhookOriginNotAllowed,
            format!(
                "{origin} is not a receiver the operator listed (webhooks.allowed_origins); \
                 Kage posts from its own address to nothing else"
            ),
        )
        .with("field", FIELD)
        .with("origin", origin));
    }
    // A port the browsers refuse is refused for every receiver, a private
    // one too: being the operator's own lifts the address check, not the
    // port's (G3; QA round four, guard-04). The configuration refuses such
    // an origin at load; this holds where it was not checked.
    if let Some(port) = url
        .port_or_known_default()
        .filter(|&port| kage_core::ssrf::is_unsafe_port(port))
    {
        let refused = url_refused(&kage_core::ssrf::SsrfDenial::UnsafePort(port));
        return Err(ApiError::new(refused.code(), refused.detail()).with("field", FIELD));
    }
    // A receiver the operator said is its own may sit where the guard lets
    // nobody else go; every other one passes the guard as a target does.
    if !webhooks.is_private(&url) {
        guard(&url, &checks.config.security.ssrf(), checks.resolver)
            .await
            .map_err(|denial| {
                let refused = url_refused(&denial);
                ApiError::new(refused.code(), refused.detail()).with("field", FIELD)
            })?;
    }
    let length = webhook.secret.len();
    if !(MIN_WEBHOOK_SECRET..=MAX_WEBHOOK_SECRET).contains(&length) {
        return Err(ApiError::field(
            "webhook.secret",
            format!("a secret of {MIN_WEBHOOK_SECRET} to {MAX_WEBHOOK_SECRET} bytes"),
        ));
    }
    if webhook.progress_every == Some(0) {
        return Err(ApiError::field("webhook.progress_every", "at least 1"));
    }
    Ok(PlannedWebhook {
        url,
        origin,
        secret: webhook.secret.clone(),
        progress_every: webhook.progress_every,
    })
}

/// A JSON value with the members of every object in the order of their
/// names: two bodies that say the same thing are then the same bytes.
pub(crate) fn canonical(value: &Value) -> Value {
    match value {
        Value::Object(members) => {
            let mut sorted: Vec<(&String, &Value)> = members.iter().collect();
            sorted.sort_by(|a, b| a.0.cmp(b.0));
            Value::Object(
                sorted
                    .into_iter()
                    .map(|(name, value)| (name.clone(), canonical(value)))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.iter().map(canonical).collect()),
        other => other.clone(),
    }
}

/// What a stored job says beside the request it was accepted with: how
/// often its webhook hears of its progress.
pub(crate) const PROGRESS_EVERY: &str = "progress_every";

/// What the caller was told of the job when it was accepted.
const ADVISORIES: &str = "advisories";

/// What a stored batch says in place of its items: how many it had.
const ITEM_COUNT: &str = "item_count";

/// The job as it is stored: what was accepted, without the webhook's
/// secret and URL (kept apart, the secret sealed) and, for a batch,
/// without its items (kept as items); with it what the caller was told of
/// the job. [`stored_request`] reads it back.
pub(crate) fn stored_spec(
    request: &JobRequest,
    items: usize,
    advisories: &[Advisory],
) -> ApiResult<Value> {
    let mut spec = serde_json::to_value(request).map_err(|error| ApiError::internal(&error))?;
    if let Value::Object(members) = &mut spec {
        let progress = request.webhook().and_then(|webhook| webhook.progress_every);
        members.remove("webhook");
        if let Some(every) = progress {
            members.insert(PROGRESS_EVERY.to_owned(), json!(every));
        }
        if !advisories.is_empty() {
            members.insert(ADVISORIES.to_owned(), json!(advisories));
        }
        if matches!(request, JobRequest::Batch(_)) {
            members.remove("urls");
            members.remove("items");
            members.insert(ITEM_COUNT.to_owned(), json!(items));
        }
    }
    Ok(spec)
}

/// The request a stored job was accepted with, read back from what
/// [`stored_spec`] kept of it: without its webhook, and a batch without
/// its items. What `stored_spec` put beside the request is no member of
/// it, and a request refuses members it does not know, so this is the one
/// way a worker reads a job's request, whatever its kind.
///
/// # Errors
///
/// Fails when what is stored is no job request.
pub(crate) fn stored_request(spec: &Value) -> Result<JobRequest, serde_json::Error> {
    let mut spec = spec.clone();
    if let Value::Object(members) = &mut spec {
        members.remove(PROGRESS_EVERY);
        members.remove(ITEM_COUNT);
        members.remove(ADVISORIES);
    }
    serde_json::from_value(spec)
}

/// What the caller was told of a stored job when it was accepted.
pub(crate) fn stored_advisories(spec: &Value) -> Vec<Advisory> {
    spec.get(ADVISORIES)
        .and_then(|told| serde_json::from_value(told.clone()).ok())
        .unwrap_or_default()
}

/// How often a stored job's webhook hears of its progress: every so many
/// items, when it asked.
pub(crate) fn stored_progress(spec: &Value) -> Option<u32> {
    spec.get(PROGRESS_EVERY)
        .and_then(Value::as_u64)
        .and_then(|every| u32::try_from(every).ok())
        .filter(|every| *every > 0)
}

#[cfg(test)]
mod tests {
    use kage_browser::contract::FlowAction;
    use kage_core::config::Config;
    use kage_core::domain::{Level, SessionId};
    use kage_core::ids::ApiKeyId;
    use kage_core::pacing::PacingProfiles;
    use kage_core::policy::{DomainPolicies, PolicySet};
    use serde_json::{Value, json};

    use super::{
        Checks, FlowJob, JobRequest, canonical, plan_batch, plan_flow, plan_webhook,
        stored_advisories, stored_progress, stored_request, stored_spec,
    };
    use crate::advisory::Advisory;
    use crate::error::{ApiError, ErrorCode};

    const PACING: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../policies/pacing-profiles.yaml"
    ));
    const SIGNATURES: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../policies/block-signatures.yaml"
    ));

    fn config(overrides: &[(&str, &str)]) -> Config {
        let base = [
            ("KAGE__DATABASE__URL", "postgres://kage@localhost/kage"),
            ("KAGE__SIDECAR__TOKEN", "token"),
            (
                "KAGE__SECRETS__MASTER_KEY",
                "0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f",
            ),
        ];
        Config::load(
            None,
            base.iter()
                .chain(overrides)
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned())),
        )
        .unwrap()
    }

    fn policies(domains: &str) -> PolicySet {
        PolicySet {
            domains: DomainPolicies::from_yaml(domains).unwrap(),
            pacing: PacingProfiles::from_yaml(PACING).unwrap(),
            signatures: kage_core::classifier::SignatureSet::from_yaml(SIGNATURES).unwrap(),
            consent: kage_core::policy::ConsentDialogs::default(),
        }
    }

    /// A job as written, at level 3 where it names none: a flow's own, a
    /// batch's or a crawl's defaults.
    fn job(mut body: Value) -> JobRequest {
        match body["type"].as_str() {
            Some("flow") if body.get("level").is_none() => body["level"] = json!(3),
            Some("batch" | "crawl") => {
                let mut defaults = body.get("defaults").cloned().unwrap_or_else(|| json!({}));
                if defaults.get("level").is_none() {
                    defaults["level"] = json!(3);
                    body["defaults"] = defaults;
                }
            }
            _ => {}
        }
        serde_json::from_value(body).unwrap()
    }

    #[tokio::test]
    async fn every_item_of_a_batch_ends_with_a_level_and_a_job_keeps_no_credential() {
        let config = config(&[]);
        let policies = policies("");
        let checks = Checks {
            config: &config,
            policies: &policies,
            resolver: None,
            key: ApiKeyId::new(),
        };
        let as_written = |body: Value| -> super::BatchJob {
            let JobRequest::Batch(batch) = serde_json::from_value(body).unwrap() else {
                panic!("not a batch");
            };
            batch
        };

        // Nothing names one: the first item is refused, and says so.
        let none = plan_batch(
            &as_written(json!({ "type": "batch", "urls": ["https://shop.example/a"] })),
            checks,
        )
        .await
        .unwrap_err();
        assert_eq!(none.code(), ErrorCode::LevelRequired);
        assert_eq!(none.problem().extensions["item"], 0);
        // An item's own takes the default's place; one without it inherits.
        let mixed = plan_batch(
            &as_written(json!({
                "type": "batch",
                "urls": ["https://shop.example/a"],
                "items": [{ "url": "https://shop.example/b", "level": 0 }],
                "defaults": { "level": 2 },
            })),
            checks,
        )
        .await
        .unwrap();
        let levels: Vec<Level> = mixed.iter().map(|item| item.planned.level).collect();
        assert_eq!(levels, [Level::Fast, Level::Plain]);
        assert_eq!(mixed[1].input["level"], 0);
        // An item that names none where the defaults name none either.
        let half = plan_batch(
            &as_written(json!({
                "type": "batch",
                "items": [{ "url": "https://shop.example/a", "level": 3 }, { "url": "https://shop.example/b" }],
            })),
            checks,
        )
        .await
        .unwrap_err();
        assert_eq!(half.code(), ErrorCode::LevelRequired);
        assert_eq!(half.problem().extensions["item"], 1);

        // A caller's credential is a fetch's to send, never a job's to keep.
        for (level, name) in [
            (0, "Cookie"),
            (0, "authorization"),
            (1, "Cookie"),
            (1, "authorization"),
        ] {
            let kept = plan_batch(
                &as_written(json!({
                    "type": "batch",
                    "items": [{ "url": "https://shop.example/a", "level": level, "headers": { name: "x" } }],
                })),
                checks,
            )
            .await
            .unwrap_err();
            assert_eq!(kept.code(), ErrorCode::HeaderDenied, "{name}");
            assert_eq!(kept.problem().extensions["header"], name);
        }
        // Nor in the defaults, whose headers no item uses here: they are
        // kept with the job all the same (F513).
        for (headers, code) in [
            (json!({ "Cookie": "sid=1" }), ErrorCode::HeaderDenied),
            (json!({ "AUTHORIZATION": "t0k3n" }), ErrorCode::HeaderDenied),
            (
                json!({ " Authorization": "t0k3n" }),
                ErrorCode::HeaderInvalid,
            ),
            (json!({ "Cookie\t": "sid=1" }), ErrorCode::HeaderInvalid),
            (json!([["Cookie", "sid=1"]]), ErrorCode::ValidationFailed),
        ] {
            let kept = plan_batch(
                &as_written(json!({
                    "type": "batch",
                    "defaults": { "level": 0, "headers": headers },
                    "items": [{ "url": "https://shop.example/a", "headers": { "X-A": "1" } }],
                })),
                checks,
            )
            .await
            .unwrap_err();
            assert_eq!(kept.code(), code, "{headers}");
            assert!(!kept.to_string().contains("t0k3n"), "{kept}");
        }
        // Visitors are personas, which level 0 has none of.
        let visitors = plan_batch(
            &as_written(json!({
                "type": "batch", "urls": ["https://shop.example/a"], "visitors": 1,
                "defaults": { "level": 0 },
            })),
            checks,
        )
        .await
        .unwrap_err();
        assert_eq!(visitors.problem().extensions["field"], "visitors");
    }

    #[tokio::test]
    async fn a_flow_is_a_browsers_at_level_two_or_three() {
        let open = policies("");
        let goto = json!({ "action": "goto", "url": "https://shop.example/" });
        let body = |level: Value, behavior: Option<Value>| {
            let mut body = json!({ "type": "flow", "actions": [goto.clone()], "level": level });
            if let Some(behavior) = behavior {
                body["behavior"] = behavior;
            }
            body
        };
        for level in [2, 3] {
            let planned = flow(body(json!(level), None), &open).await.unwrap();
            assert_eq!(u64::from(planned.planned.level.number()), level);
        }
        for level in [0, 1] {
            let refused = flow(body(json!(level), None), &open).await.unwrap_err();
            assert_eq!(refused.code(), ErrorCode::ValidationFailed);
            assert_eq!(refused.problem().extensions["field"], "level");
        }
        let missing = flow(body(Value::Null, None), &open).await.unwrap_err();
        assert_eq!(missing.code(), ErrorCode::LevelRequired);
        // What a person's habits change is level 3's.
        let habits = json!({ "dwell_ms": 3000 });
        let still = flow(body(json!(2), Some(habits.clone())), &open)
            .await
            .unwrap_err();
        assert_eq!(still.problem().extensions["field"], "behavior");
        flow(body(json!(3), Some(habits)), &open).await.unwrap();
    }

    async fn batch(body: Value, config: &Config, policies: &PolicySet) -> Result<usize, ApiError> {
        let JobRequest::Batch(batch) = job(body) else {
            panic!("not a batch");
        };
        let checks = Checks {
            config,
            policies,
            resolver: None,
            key: ApiKeyId::new(),
        };
        plan_batch(&batch, checks).await.map(|items| items.len())
    }

    #[tokio::test]
    async fn a_flow_in_a_session_is_never_run_again() {
        let script = |session: Option<&str>| {
            let mut body = json!({
                "type": "flow",
                "actions": [{ "action": "goto", "url": "https://shop.example/" }],
                "max_retries": 3,
            });
            if let Some(session) = session {
                body["session_id"] = json!(session);
            }
            body
        };

        // By itself a flow is run again by another persona after a block,
        // as often as it says.
        let free = flow(script(None), &policies("")).await.unwrap();
        assert_eq!(free.planned.order.max_retries, Some(3));
        // In a session there is no other persona, whatever it says.
        let bound = flow(script(Some("proj-1")), &policies("")).await.unwrap();
        assert_eq!(bound.planned.order.max_retries, Some(0));
        assert_eq!(
            bound.planned.order.session.as_ref().map(SessionId::as_str),
            Some("proj-1")
        );
    }

    async fn flow(body: Value, policies: &PolicySet) -> Result<super::PlannedFlow, ApiError> {
        let config = config(&[]);
        let JobRequest::Flow(flow) = job(body) else {
            panic!("not a flow");
        };
        plan_flow(
            &flow,
            Checks {
                config: &config,
                policies,
                resolver: None,
                key: ApiKeyId::new(),
            },
        )
        .await
    }

    #[tokio::test]
    async fn the_items_of_a_batch_are_fetches_with_the_defaults_in_them() {
        let config = config(&[]);
        let policies = policies("");
        let JobRequest::Batch(request) = job(json!({
            "type": "batch",
            "urls": ["https://shop.example/a", "https://Other.example/b"],
            "items": [{ "url": "https://shop.example/c", "include": ["dom", "screenshot"] }],
            "defaults": { "include": ["dom"], "behavior": { "scroll_depth": 0.3 } },
        })) else {
            panic!("not a batch");
        };
        let checks = Checks {
            config: &config,
            policies: &policies,
            resolver: None,
            key: ApiKeyId::new(),
        };

        let items = plan_batch(&request, checks).await.unwrap();

        assert_eq!(items.len(), 3);
        // In the order given, urls first; the site is the host.
        assert_eq!(
            items
                .iter()
                .map(|item| item.site.as_str())
                .collect::<Vec<_>>(),
            ["shop.example", "other.example", "shop.example"]
        );
        // Stored whole: the defaults are in every item, and an item's own
        // value takes the default's place.
        assert_eq!(items[0].input["url"], "https://shop.example/a");
        assert_eq!(items[0].input["include"], json!(["dom"]));
        assert_eq!(items[0].input["behavior"]["scroll_depth"], 0.3);
        assert_eq!(items[2].input["include"], json!(["dom", "screenshot"]));
        assert_eq!(items[2].input["behavior"]["scroll_depth"], 0.3);
        assert!(items[2].planned.order.capture.screenshot.is_some());
        assert!(items[0].planned.order.capture.screenshot.is_none());
    }

    #[tokio::test]
    async fn an_item_is_refused_for_what_a_fetch_is_refused_for_and_says_which() {
        let config = config(&[("KAGE__JOBS__MAX_ITEMS", "3")]);
        let policies = policies("");
        let refused = |body: Value| {
            let (config, policies) = (config.clone(), policies.clone());
            async move { batch(body, &config, &policies).await.unwrap_err() }
        };

        // The guard, the header denylist, the render rules: a fetch's.
        let denied = refused(json!({
            "type": "batch",
            "urls": ["https://shop.example/a", "http://169.254.169.254/latest"],
        }))
        .await;
        assert_eq!(denied.code(), ErrorCode::SsrfDenied);
        assert_eq!(denied.problem().extensions["item"], 1);
        let header = refused(json!({
            "type": "batch",
            "items": [{ "url": "https://shop.example/a", "level": 1,
                        "headers": { "X-Forwarded-For": "203.0.113.7" } }],
        }))
        .await;
        assert_eq!(header.code(), ErrorCode::HeaderDenied);
        assert_eq!(header.problem().extensions["header"], "X-Forwarded-For");
        assert_eq!(header.problem().extensions["item"], 0);
        let render = refused(json!({
            "type": "batch",
            "urls": ["https://shop.example/a"],
            "defaults": { "method": "POST" },
        }))
        .await;
        assert_eq!(render.code(), ErrorCode::LevelNeedsHttp);
        let unknown = refused(json!({
            "type": "batch",
            "items": [{ "url": "https://shop.example/a", "locale": "de" }],
        }))
        .await;
        assert_eq!(unknown.code(), ErrorCode::ValidationFailed);
        assert_eq!(
            refused(json!({ "type": "batch", "items": ["https://shop.example/a"] }))
                .await
                .code(),
            ErrorCode::ValidationFailed
        );

        // What is the job's is not an item's or a default's.
        for body in [
            json!({ "type": "batch", "items": [{ "url": "https://shop.example/a", "session_id": "s" }] }),
            json!({ "type": "batch", "urls": ["https://shop.example/a"], "defaults": { "session_id": "s" } }),
            json!({ "type": "batch", "urls": ["https://shop.example/a"], "defaults": { "url": "https://x.example/" } }),
        ] {
            assert_eq!(refused(body).await.code(), ErrorCode::ValidationFailed);
        }
        // A default that no item uses, as each has its own, is read all the same.
        for (member, wrong, own) in [
            ("timeout_ms", json!("soon"), json!(30_000)),
            ("include", json!(["everything"]), json!(["dom"])),
        ] {
            let mut item = json!({ "url": "https://shop.example/a", "level": 3 });
            item[member] = own;
            let mut body = json!({ "type": "batch", "items": [item], "defaults": {} });
            body["defaults"][member] = wrong;
            let unused = refused(body).await;
            assert_eq!(unused.code(), ErrorCode::ValidationFailed);
            let problem = unused.problem();
            let field = problem.extensions["field"].as_str().unwrap();
            assert!(field.starts_with(&format!("defaults.{member}")), "{field}");
        }
        // No items, and more than a job may have.
        assert_eq!(
            refused(json!({ "type": "batch" })).await.code(),
            ErrorCode::ValidationFailed
        );
        let many = refused(json!({
            "type": "batch",
            "urls": ["https://a.example/", "https://b.example/", "https://c.example/", "https://d.example/"],
        }))
        .await;
        assert_eq!(many.problem().extensions["maximum"], 3);
    }

    #[tokio::test]
    async fn a_batch_may_ask_for_as_many_visitors_as_the_pacing_allows_and_no_more() {
        let config = config(&[]);
        let human = policies("");
        let urls = json!(["https://shop.example/a", "https://shop.example/b"]);

        for visitors in [1, 3] {
            let body = json!({ "type": "batch", "urls": urls, "visitors": visitors });
            assert_eq!(batch(body, &config, &human).await.unwrap(), 2);
        }
        let refused = batch(
            json!({ "type": "batch", "urls": urls, "visitors": 4 }),
            &config,
            &human,
        )
        .await
        .unwrap_err();
        // Refused with the limit, not reduced to it.
        assert_eq!(refused.code(), ErrorCode::ValidationFailed);
        let problem = refused.problem();
        assert_eq!(problem.extensions["field"], "visitors");
        assert_eq!(problem.extensions["maximum"], 3);
        assert_eq!(problem.extensions["site"], "shop.example");
        assert_eq!(
            batch(
                json!({ "type": "batch", "urls": urls, "visitors": 0 }),
                &config,
                &human
            )
            .await
            .unwrap_err()
            .code(),
            ErrorCode::ValidationFailed
        );
        // A session is one persona (F709).
        for (visitors, most) in [(json!(1), None), (json!(null), None), (json!(3), Some(1))] {
            let body = json!({
                "type": "batch", "urls": urls, "visitors": visitors, "session_id": "s-1",
            });
            match (batch(body, &config, &human).await, most) {
                (Ok(items), None) => assert_eq!(items, 2),
                (Err(refused), Some(most)) => {
                    let problem = refused.problem();
                    assert_eq!(refused.code(), ErrorCode::ValidationFailed);
                    assert_eq!(problem.extensions["field"], "visitors");
                    assert_eq!(problem.extensions["maximum"], most);
                }
                (found, _) => panic!("{visitors}: {found:?}"),
            }
        }
        // A faster pacing allows more, where the policy does not lock it.
        let fast = json!({
            "type": "batch", "urls": urls, "visitors": 8,
            "defaults": { "pacing": { "profile": "fast" } },
        });
        assert_eq!(batch(fast.clone(), &config, &human).await.unwrap(), 2);
        let locked = policies("defaults:\n  pacing_locked: true\n");
        assert_eq!(
            batch(fast, &config, &locked)
                .await
                .unwrap_err()
                .problem()
                .extensions["maximum"],
            3
        );
    }

    #[tokio::test]
    async fn a_flow_becomes_one_browser_attempt_with_its_steps_as_the_sidecar_takes_them() {
        let planned = flow(
            json!({
                "type": "flow",
                "actions": [
                    { "action": "goto", "url": "https://shop.example/start" },
                    { "action": "click", "selector": "#next", "timeout_ms": 5000 },
                    { "action": "wait_for", "url": "**/listing?page=2" },
                    { "action": "type", "selector": "#q", "text": "blue" },
                    { "action": "press", "key": "Enter" },
                    { "action": "scroll", "depth": 0.5 },
                    { "action": "select", "selector": "#sort", "value": "price" },
                    { "action": "hover", "selector": "#menu" },
                    { "action": "back" },
                    { "action": "assert", "text_contains": "Listing" },
                    { "action": "extract", "include": ["dom", "xhr"] },
                    { "action": "screenshot", "options": { "full_page": true, "format": "png" } },
                    { "action": "pdf" },
                ],
                "include": ["dom", "headers", "screenshot"],
                "behavior": { "dwell_ms": 3000, "typos": true },
                "persona": { "engines": ["firefox"] },
                "timeout_ms": 240_000,
            }),
            &policies(""),
        )
        .await
        .unwrap();

        let order = &planned.planned.order;
        assert_eq!(planned.site, "shop.example");
        assert_eq!(order.url.as_str(), "https://shop.example/start");
        assert_eq!(order.level, Level::Human);
        assert_eq!(order.timeout, Some(std::time::Duration::from_secs(240)));
        assert_eq!(order.engines, [kage_core::domain::Engine::Firefox]);
        assert_eq!(
            order.behavior.unwrap().dwell,
            Some(std::time::Duration::from_secs(3))
        );
        assert!(order.capture.screenshot.is_some() && order.keep.screenshot);
        let plan = order.flow.as_ref().unwrap();
        assert!(plan.typos);
        assert_eq!(plan.actions.len(), 13);
        assert!(matches!(
            &plan.actions[0],
            FlowAction::Goto { url, human: None, .. } if url == "https://shop.example/start"
        ));
        assert!(matches!(
            &plan.actions[1],
            FlowAction::Click { selector, timeout_ms: Some(5000), human: None } if selector == "#next"
        ));
        assert!(matches!(
            &plan.actions[2],
            FlowAction::WaitFor { url: Some(url), selector: None, ms: None, .. }
                if url == "**/listing?page=2"
        ));
        assert!(matches!(
            &plan.actions[8],
            FlowAction::Back { human: None, .. }
        ));
        // The capturing steps say what they keep; the others keep nothing.
        let keeps: Vec<bool> = planned.keeps.iter().map(Option::is_some).collect();
        assert_eq!(
            keeps,
            [
                false, false, false, false, false, false, false, false, false, false, true, true,
                true
            ]
        );
        let extract = planned.keeps[10].unwrap();
        assert!(extract.keep.dom && extract.keep.xhr && !extract.keep.screenshot);
        assert!(extract.extract.is_none());
        assert!(planned.keeps[11].unwrap().keep.screenshot);
        assert!(planned.keeps[12].unwrap().keep.pdf);
        assert!(matches!(
            &plan.actions[10],
            FlowAction::Extract { capture, .. } if capture.dom && capture.xhr.is_some()
        ));
        // Three minutes when the flow does not say.
        let unhurried = flow(
            json!({ "type": "flow", "actions": [{ "action": "goto", "url": "https://shop.example/" }] }),
            &policies(""),
        )
        .await
        .unwrap();
        assert_eq!(
            unhurried.planned.order.timeout,
            Some(std::time::Duration::from_secs(180))
        );
        assert!(!unhurried.planned.order.flow.unwrap().typos);
    }

    #[tokio::test]
    async fn a_flow_presses_the_keys_a_page_hears_and_no_key_of_the_browser() {
        let open = policies("");
        let pressed = |key: &'static str, human: bool| {
            let policies = open.clone();
            async move {
                flow(
                    json!({
                        "type": "flow",
                        "actions": [
                            { "action": "goto", "url": "https://shop.example/" },
                            { "action": "press", "key": key, "human": human },
                        ],
                    }),
                    &policies,
                )
                .await
            }
        };
        for key in "F1 F3 F6 F7 F10 F11 F12 ContextMenu Shift+F10 Control+Shift+F6 F10+a \
                    Shift+ContextMenu Alt AltLeft AltRight Shift+Alt Control+Tab Control+Shift+Tab \
                    Shift+ControlLeft+Tab ControlOrMeta+Tab"
            .split(' ')
        {
            for human in [true, false] {
                let error = pressed(key, human).await.unwrap_err();
                assert_eq!(error.code(), ErrorCode::ValidationFailed, "{key}");
                let problem = error.problem();
                assert_eq!(problem.extensions["step"], 1, "{key}");
                assert_eq!(problem.extensions["field"], "actions[1].key", "{key}");
            }
        }
        for key in "F2 F4 F5 F8 F9 Enter Escape Tab Backspace Delete Insert ArrowUp Home End \
                    PageUp PageDown Shift Control AltGraph F 1 ' / + ñ"
            .split(' ')
        {
            let planned = pressed(key, true).await.unwrap();
            assert!(
                matches!(
                    &planned.planned.order.flow.as_ref().unwrap().actions[1],
                    FlowAction::Press { key: sent, .. } if sent == key
                ),
                "{key}"
            );
        }
        // The combinations are the driver's, which a site's policy allows.
        for key in "Shift+Tab Control+A Control++ Alt+ArrowLeft Alt+F4 Alt++".split(' ') {
            assert!(!super::is_browser_key(key), "{key}");
        }
    }

    #[tokio::test]
    async fn a_flow_that_cannot_run_as_asked_is_refused_and_says_which_step() {
        let open = policies("");
        let refused = |body: Value| {
            let policies = open.clone();
            async move { flow(body, &policies).await.unwrap_err() }
        };
        let goto = json!({ "action": "goto", "url": "https://shop.example/" });

        // It starts with a goto, and has steps.
        let first = refused(
            json!({ "type": "flow", "actions": [{ "action": "click", "selector": "#a" }] }),
        )
        .await;
        assert_eq!(first.code(), ErrorCode::ValidationFailed);
        assert_eq!(first.problem().extensions["step"], 0);
        assert_eq!(
            refused(json!({ "type": "flow", "actions": [] }))
                .await
                .code(),
            ErrorCode::ValidationFailed
        );
        // Every page it is sent to passes the guard.
        let denied = refused(json!({
            "type": "flow",
            "actions": [goto, { "action": "goto", "url": "http://10.0.0.5/admin" }],
        }))
        .await;
        assert_eq!(denied.code(), ErrorCode::SsrfDenied);
        let problem = denied.problem();
        assert_eq!(problem.extensions["step"], 1);
        assert_eq!(problem.extensions["field"], "actions[1].url");
        assert_eq!(
            refused(json!({ "type": "flow", "actions": [goto, { "action": "goto", "url": "not a url" }] }))
                .await
                .code(),
            ErrorCode::InvalidUrl
        );
        // Conditions that are one of several.
        for step in [
            json!({ "action": "wait_for" }),
            json!({ "action": "wait_for", "selector": "#a", "ms": 5 }),
            json!({ "action": "wait_for", "ms": 500_000 }),
            json!({ "action": "assert" }),
            json!({ "action": "assert", "selector": "#a", "text_contains": "b" }),
            json!({ "action": "click", "selector": "" }),
            json!({ "action": "scroll", "depth": 1.5 }),
            json!({ "action": "press", "key": "" }),
            json!({ "action": "click", "selector": "#a", "timeout_ms": 5 }),
            json!({ "action": "extract", "include": ["screenshot"] }),
            json!({ "action": "extract", "extract": { "links": false } }),
        ] {
            let error = refused(json!({ "type": "flow", "actions": [goto, step] })).await;
            assert!(
                matches!(
                    error.code(),
                    ErrorCode::ValidationFailed | ErrorCode::LevelIncludeConflict
                ),
                "{step}: {error}"
            );
            assert_eq!(error.problem().extensions["step"], 1, "{step}");
        }
        // The whole flow's time, and what it shares with a fetch.
        assert_eq!(
            refused(json!({ "type": "flow", "actions": [goto], "timeout_ms": 5000 }))
                .await
                .code(),
            ErrorCode::TimeoutTooShort
        );
        assert_eq!(
            refused(json!({ "type": "flow", "actions": [goto], "timeout_ms": 900_000 }))
                .await
                .code(),
            ErrorCode::ValidationFailed
        );
        assert_eq!(
            refused(
                json!({ "type": "flow", "actions": [goto], "behavior": { "dwell_ms": 900_000 } })
            )
            .await
            .code(),
            ErrorCode::ValidationFailed
        );
    }

    #[tokio::test]
    async fn a_step_done_by_the_driver_is_refused_unless_the_sites_policy_allows_it() {
        let body = json!({
            "type": "flow",
            "actions": [
                { "action": "goto", "url": "https://shop.example/" },
                { "action": "click", "selector": "#a" },
                { "action": "back", "human": false },
            ],
        });

        let denied = flow(body.clone(), &policies("")).await.unwrap_err();
        assert_eq!(denied.code(), ErrorCode::DriverInputDenied);
        let problem = denied.problem();
        assert_eq!(problem.extensions["step"], 2);
        assert_eq!(problem.extensions["field"], "actions[2].human");
        assert_eq!(problem.extensions["site"], "shop.example");

        // Where the operator said the site does not look, it is taken as
        // written; `human: true` is what a step is anyway.
        let allowed = policies("domains:\n  shop.example:\n    driver_input: true\n");
        let planned = flow(body, &allowed).await.unwrap();
        let actions = planned.planned.order.flow.unwrap().actions;
        assert!(matches!(
            actions[2],
            FlowAction::Back {
                human: Some(false),
                ..
            }
        ));
        let explicit = json!({
            "type": "flow",
            "actions": [
                { "action": "goto", "url": "https://shop.example/" },
                { "action": "click", "selector": "#a", "human": true },
            ],
        });
        assert!(flow(explicit, &policies("")).await.is_ok());
        // The steps that send no input have no such switch at all.
        let unknown = serde_json::from_value::<FlowJob>(json!({
            "actions": [{ "action": "goto", "url": "https://shop.example/", "human": false }],
        }));
        assert!(unknown.is_err());
    }

    #[tokio::test]
    async fn every_goto_of_a_flow_meets_the_floor_of_its_own_site() {
        let floors = policies(
            "domains:\n  rules.example:\n    min_level: 3\n  open.example:\n    driver_input: true\n",
        );
        // The second goto goes to a site whose floor is above the flow's
        // level (jobs-05): refused at acceptance, with the step named.
        let below = json!({
            "type": "flow",
            "level": 2,
            "actions": [
                { "action": "goto", "url": "https://shop.example/landing" },
                { "action": "goto", "url": "https://rules.example/landing" },
            ],
        });
        let refused = flow(below, &floors).await.unwrap_err();
        assert_eq!(refused.code(), ErrorCode::LevelBelowPolicy);
        let problem = refused.problem();
        assert_eq!(problem.extensions["step"], 1);
        assert_eq!(problem.extensions["field"], "actions[1].url");
        assert_eq!(problem.extensions["min_level"], 3);
        // At the site's floor it is taken.
        let at_floor = json!({
            "type": "flow",
            "level": 3,
            "actions": [
                { "action": "goto", "url": "https://shop.example/landing" },
                { "action": "goto", "url": "https://rules.example/landing" },
            ],
        });
        assert!(flow(at_floor, &floors).await.is_ok());

        // A step done by the driver is judged by the site whose page it
        // acts on: allowed after a goto to the site that allows it,
        // refused after a goto to one that does not, whatever the first
        // site says.
        let on_open = json!({
            "type": "flow",
            "actions": [
                { "action": "goto", "url": "https://shop.example/" },
                { "action": "goto", "url": "https://open.example/" },
                { "action": "click", "selector": "#a", "human": false },
            ],
        });
        assert!(flow(on_open, &floors).await.is_ok());
        let off_open = json!({
            "type": "flow",
            "actions": [
                { "action": "goto", "url": "https://open.example/" },
                { "action": "goto", "url": "https://shop.example/" },
                { "action": "click", "selector": "#a", "human": false },
            ],
        });
        let denied = flow(off_open, &floors).await.unwrap_err();
        assert_eq!(denied.code(), ErrorCode::DriverInputDenied);
        let problem = denied.problem();
        assert_eq!(problem.extensions["step"], 2);
        assert_eq!(problem.extensions["site"], "shop.example");
        // A site named with its root dot is that site (F104).
        let dotted = json!({
            "type": "flow",
            "actions": [
                { "action": "goto", "url": "https://open.example/" },
                { "action": "goto", "url": "https://shop.example./" },
                { "action": "click", "selector": "#a", "human": false },
            ],
        });
        let denied = flow(dotted, &floors).await.unwrap_err();
        assert_eq!(denied.code(), ErrorCode::DriverInputDenied);
        assert_eq!(denied.problem().extensions["site"], "shop.example");
    }

    #[tokio::test]
    async fn a_webhook_goes_only_to_a_receiver_the_operator_listed() {
        let listed = config(&[
            (
                "KAGE__WEBHOOKS__ALLOWED_ORIGINS",
                "[\"https://hooks.example.org\", \"http://app:3000\", \"https://10.0.0.9\"]",
            ),
            ("KAGE__WEBHOOKS__PRIVATE_ORIGINS", "[\"http://app:3000\"]"),
        ]);
        let none = config(&[]);
        let policies = policies("");
        let check = |config: &Config, url: &str, secret: &str| {
            let (config, policies) = (config.clone(), policies.clone());
            let field = super::WebhookField {
                url: url.to_owned(),
                secret: secret.to_owned(),
                progress_every: Some(10),
            };
            async move {
                plan_webhook(
                    &field,
                    Checks {
                        config: &config,
                        policies: &policies,
                        resolver: None,
                        key: ApiKeyId::new(),
                    },
                )
                .await
            }
        };
        let secret = "a secret of sixteen bytes or more";

        let public = check(&listed, "https://hooks.example.org/kage?t=1", secret)
            .await
            .unwrap();
        assert_eq!(public.origin, "https://hooks.example.org:443");
        assert_eq!(public.progress_every, Some(10));
        // The operator's own receiver may be where nobody else may go.
        let private = check(&listed, "http://app:3000/hooks", secret)
            .await
            .unwrap();
        assert_eq!(private.origin, "http://app:3000");

        // Nothing is listed by default, so no job has a webhook.
        let unlisted = check(&none, "https://hooks.example.org/kage", secret)
            .await
            .unwrap_err();
        assert_eq!(unlisted.code(), ErrorCode::WebhookOriginNotAllowed);
        assert_eq!(
            unlisted.problem().extensions["origin"],
            "https://hooks.example.org:443"
        );
        // Another origin than the listed one: a target, say.
        for url in [
            "https://target.example/hook",
            "http://hooks.example.org/kage",
            "https://hooks.example.org:8443/kage",
            "http://app:3001/hooks",
        ] {
            assert_eq!(
                check(&listed, url, secret).await.unwrap_err().code(),
                ErrorCode::WebhookOriginNotAllowed,
                "{url}"
            );
        }
        // Listed, but not as the operator's own: the guard holds.
        assert_eq!(
            check(&listed, "https://10.0.0.9/hook", secret)
                .await
                .unwrap_err()
                .code(),
            ErrorCode::SsrfDenied
        );
        // Not a URL Kage posts to at all.
        for url in [
            "hooks.example.org/kage",
            "ftp://hooks.example.org/kage",
            "https://user:pw@hooks.example.org/kage",
        ] {
            assert_eq!(
                check(&listed, url, secret).await.unwrap_err().code(),
                ErrorCode::InvalidUrl,
                "{url}"
            );
        }
        // The secret has a length.
        for secret in ["short", &"x".repeat(300)] {
            let refused = check(&listed, "https://hooks.example.org/kage", secret)
                .await
                .unwrap_err();
            assert_eq!(refused.problem().extensions["field"], "webhook.secret");
        }
    }

    #[test]
    fn what_the_caller_was_told_is_kept_beside_the_request_and_no_part_of_it() {
        let request = job(json!({ "type": "crawl", "seeds": ["https://shop.example/"] }));
        let told: Vec<Advisory> = serde_json::from_value(json!([{
            "code": "volume_over_a_day", "detail": "much", "sites_total": 1,
            "sites": [{ "site": "shop.example", "pages": 900, "read_today": 0, "waiting": 0,
                        "visitors": 1, "pages_per_visitor_per_day": 300, "days": 3,
                        "changed_by": ["pacing"], "ends_first": null }],
        }]))
        .unwrap();

        let spec = stored_spec(&request, 0, &told).unwrap();

        assert_eq!(stored_advisories(&spec), told);
        assert_eq!(stored_request(&spec).unwrap(), request);
        // A job of before, and one whose notice this release cannot read.
        assert_eq!(stored_advisories(&json!({})), []);
        assert_eq!(
            stored_advisories(&json!({ "advisories": [{ "code": "new" }] })),
            []
        );
    }

    #[test]
    fn a_job_is_stored_without_its_secret_and_hashed_whatever_the_order_of_its_members() {
        let request = job(json!({
            "type": "batch",
            "urls": ["https://shop.example/a"],
            "visitors": 2,
            "webhook": { "url": "https://hooks.example.org/kage?token=t", "secret": "a secret of sixteen bytes or more",
                         "progress_every": 5 },
        }));

        let spec = stored_spec(&request, 1, &[]).unwrap();
        assert!(spec.get("advisories").is_none());

        let text = spec.to_string();
        assert!(
            !text.contains("a secret of sixteen bytes or more")
                && !text.contains("hooks.example.org")
        );
        assert_eq!(spec["type"], "batch");
        assert_eq!(spec["visitors"], 2);
        assert_eq!(spec["progress_every"], 5);
        assert_eq!(spec["item_count"], 1);
        assert!(spec.get("urls").is_none());
        assert_eq!(request.webhook().unwrap().progress_every, Some(5));
        assert_eq!(request.session_id(), None);
        // A flow keeps its steps: they are what is run.
        let flow = job(json!({
            "type": "flow",
            "session_id": "s-1",
            "actions": [{ "action": "goto", "url": "https://shop.example/" }],
        }));
        assert_eq!(
            stored_spec(&flow, 2, &[]).unwrap()["actions"][0]["action"],
            "goto"
        );
        assert_eq!(flow.session_id(), Some("s-1"));

        let one: Value =
            serde_json::from_str(r#"{"b":{"y":1,"x":[{"k":2,"a":1}]},"a":true}"#).unwrap();
        let other: Value =
            serde_json::from_str(r#"{"a":true,"b":{"x":[{"a":1,"k":2}],"y":1}}"#).unwrap();
        assert_eq!(canonical(&one).to_string(), canonical(&other).to_string());
        assert_eq!(
            canonical(&one).to_string(),
            r#"{"a":true,"b":{"x":[{"a":1,"k":2}],"y":1}}"#
        );
    }

    #[test]
    fn a_stored_job_is_read_back_as_the_request_it_was_whatever_its_kind() {
        let webhook = json!({
            "url": "https://hooks.example.org/kage",
            "secret": "a secret of sixteen bytes or more",
            "progress_every": 5,
        });
        let bodies = [
            json!({
                "type": "batch",
                "urls": ["https://shop.example/a", "https://shop.example/b"],
                "defaults": { "level": 1 },
                "visitors": 2,
            }),
            json!({
                "type": "flow",
                "actions": [
                    { "action": "goto", "url": "https://shop.example/" },
                    { "action": "extract", "include": ["dom"] },
                ],
                "behavior": { "dwell_ms": 4000 },
            }),
            json!({
                "type": "crawl",
                "seeds": ["https://shop.example/"],
                "max_depth": 2,
                "defaults": { "include": ["headers"] },
            }),
        ];
        for body in bodies {
            let kind = body["type"].clone();
            // What a job without a webhook is stored as is read back as it
            // was; a batch without the items, which are kept as items.
            let mut expected = body.clone();
            if kind == "batch" {
                expected.as_object_mut().unwrap().remove("urls");
            }
            let plain = job(body.clone());
            assert_eq!(
                stored_request(&stored_spec(&plain, 2, &[]).unwrap()).unwrap(),
                job(expected.clone()),
                "{kind}"
            );
            assert_eq!(stored_progress(&stored_spec(&plain, 2, &[]).unwrap()), None);

            // And so is one whose webhook asks to hear of its progress:
            // what is kept of the webhook beside the request is no member
            // of the request.
            let mut with_webhook = body;
            with_webhook["webhook"] = webhook.clone();
            let spec = stored_spec(&job(with_webhook), 2, &[]).unwrap();
            assert_eq!(spec["progress_every"], 5, "{kind}");
            assert_eq!(stored_progress(&spec), Some(5), "{kind}");
            assert_eq!(stored_request(&spec).unwrap(), job(expected), "{kind}");
            // Read as it stands it is no request: that was the flow's road.
            assert!(
                serde_json::from_value::<JobRequest>(spec).is_err(),
                "{kind}"
            );
        }
        // What is no job is said to be none, and progress every 0 items is
        // none.
        assert!(stored_request(&json!({ "type": "walk" })).is_err());
        assert!(stored_request(&json!(null)).is_err());
        assert_eq!(stored_progress(&json!({ "progress_every": 0 })), None);
        assert_eq!(stored_progress(&json!({ "progress_every": "5" })), None);
        assert_eq!(stored_progress(&json!(null)), None);
    }
}
