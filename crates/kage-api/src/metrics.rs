//! Metrics (spec §20): the exporter behind `/metrics`, and the API's own
//! series.
//!
//! Everything in Kage records through the `metrics` facade: the pool since
//! M2, the scheduler and the forwarder since M7. Nothing was scraped until
//! a recorder was installed, which [`install`] does. `/metrics` renders
//!
//! - what the facade recorded: `kage_requests_total`,
//!   `kage_attempts_total`, `kage_attempt_duration_seconds`,
//!   `kage_proxy_state`, `kage_scheduler_wait_seconds`, `kage_queue_depth`,
//!   `kage_scheduler_in_flight`, `kage_scheduler_refusals_total`,
//!   `kage_bandwidth_bytes_total`,
//!   `kage_bandwidth_budget_ratio`, `kage_replacements_total`;
//! - what is read from the store when a scrape arrives:
//!   `kage_persona_state{state}`, `kage_selftest_score{persona,engine}`,
//!   the job gauges and `kage_breaker_open{domain}` (F126);
//! - the API's own: `kage_api_requests_total{route,method,status}` (the
//!   route is the pattern, the method one HTTP defines or `other`),
//!   `kage_api_request_duration_seconds{route,method}`,
//!   `kage_api_requests_in_flight`, `kage_api_refusals_total{code}`;
//! - the database's server lock: `kage_server_lock_held` and
//!   `kage_server_lock_confirmed_timestamp_seconds` ([`server_lock`]);
//! - the sidecars' series (`sidecar_contexts_open`,
//!   `sidecar_navigation_duration_seconds` and the rest), fetched from
//!   each sidecar that answers and merged in, so that Prometheus needs one
//!   target and never holds the sidecar token.
//!
//! Every counter whose label values are known before any event exists at
//! zero from the start of the process ([`register`]), so that its first
//! event is a change Prometheus sees and not the birth of a series (F110).

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use kage_core::config::ServerConfig;
use kage_core::domain::{JobItemState, JobKind, JobState, Level, WebhookEvent};
use kage_core::policy::PolicySet;
use metrics_exporter_prometheus::{
    BuildError, Matcher, PrometheusBuilder, PrometheusHandle, PrometheusRecorder,
};

use crate::error::ErrorCode;
use crate::jobs::crawl::ReachedField;

/// The media type of the Prometheus text format.
pub const PROMETHEUS_TEXT: &str = "text/plain; version=0.0.4; charset=utf-8";

/// How often a recorder's upkeep runs: histograms are drained and idle
/// series are let go.
pub const UPKEEP_EVERY: Duration = Duration::from_secs(5);

/// The upper bounds of every histogram of seconds: from a quick API call
/// to an attempt at its hard cap of five minutes.
const SECONDS_BUCKETS: [f64; 14] = [
    0.005, 0.025, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 20.0, 45.0, 90.0, 180.0, 300.0,
];

/// Renders what a recorder holds.
#[derive(Clone)]
pub struct MetricsHandle(PrometheusHandle);

impl fmt::Debug for MetricsHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MetricsHandle")
    }
}

impl MetricsHandle {
    /// The recorder's series in the Prometheus text format.
    pub fn render(&self) -> String {
        self.0.render()
    }

    /// Drains histograms and lets idle series go; call it every
    /// [`UPKEEP_EVERY`].
    pub fn upkeep(&self) {
        self.0.run_upkeep();
    }
}

fn builder() -> Result<PrometheusBuilder, BuildError> {
    // With buckets a histogram is a Prometheus histogram and can be
    // aggregated over instances; without, it would be a summary.
    PrometheusBuilder::new()
        .set_buckets_for_metric(Matcher::Suffix("_seconds".to_owned()), &SECONDS_BUCKETS)
}

/// Installs the exporter as the recorder of the `metrics` facade for the
/// whole process. Once per process: a second call fails.
///
/// # Errors
///
/// Fails when a recorder is installed already.
pub fn install() -> Result<MetricsHandle, BuildError> {
    let handle = builder()?.install_recorder()?;
    describe();
    register();
    Ok(MetricsHandle(handle))
}

/// Bounds the `domain` label's values as `server.metrics_max_domains` says
/// (the security review's L3), the domains the policy files name labelled
/// first, in their order: a flood of hosts right after a start cannot push
/// the operator's own sites into `other`. A domain a later reload names
/// gets a label of its own while room is left ([`name_reloaded`]). Once, at
/// the start of the server, before anything records.
pub fn bound_domains(server: &ServerConfig, policies: &PolicySet) {
    kage_scheduler::metrics::bound_domains(
        usize::try_from(server.metrics_max_domains).unwrap_or(usize::MAX),
        policies.domains.domains().keys().map(String::as_str),
    );
}

/// Names the domains a reloaded policy names for the `domain` label while
/// room is left, and says which got none: their series are counted under
/// `other`, with no breaker threshold, until the next start names the
/// policy files' domains first (QA round four, obs-01). Called by the
/// policy store after every reload that took effect.
pub fn name_reloaded(policies: &PolicySet) {
    let left = kage_scheduler::metrics::name_reloaded(
        policies.domains.domains().keys().map(String::as_str),
    );
    if let Some(first) = left.first() {
        tracing::warn!(
            domains = left.len(),
            first = %first,
            "domains the reloaded policies name have no metrics label of their own: \
             server.metrics_max_domains is reached, so they are counted as domain=\"other\" \
             (with no breaker threshold) until the next start names the policies' domains first"
        );
    }
}

/// The values of `kage_webhook_deliveries_total{result}`.
const WEBHOOK_RESULTS: [&str; 3] = ["delivered", "retry", "failed"];

/// The states a job ends in: `kage_jobs_finished_total{state}`.
const JOB_END_STATES: [JobState; 4] = [
    JobState::Succeeded,
    JobState::Partial,
    JobState::Failed,
    JobState::Cancelled,
];

/// The states an item ends in: `kage_job_items_total{state}`.
const ITEM_END_STATES: [JobItemState; 3] = [
    JobItemState::Succeeded,
    JobItemState::Failed,
    JobItemState::Cancelled,
];

/// The level label of a job whose items name different levels
/// (`kage_jobs_accepted_total{level}`, see `jobs::shared_level`).
const MIXED_LEVELS: &str = "mixed";

/// The reasons of `kage_crawl_skipped_total{reason}` that are not the
/// scope's ([`kage_crawl::scope::Skip`]): the frontier's own
/// ([`kage_crawl::frontier::Left`]).
const CRAWL_FRONTIER_REASONS: [&str; 3] = ["already_read", "ssrf_denied", "robots_denied"];

/// The values of `kage_crawl_duplicates_total{kind}`.
const CRAWL_DUPLICATE_KINDS: [&str; 2] = ["exact", "near"];

/// The codes a request is refused with for its key, its scope, its limits,
/// the head of the request (its headers, its target) or a body that says
/// it is too large (`kage_api_refusals_total{code}`): counted before the
/// handler runs, except `scope_missing`, which the handler counts when it
/// asks for its scope (F182), `jobs_limited`, which `POST /v1/jobs`
/// counts when it refuses a job for the key's open jobs (L2), and
/// `sessions_limited`, which `POST /v1/sessions` counts when it refuses a
/// session for the key's open ones (F264).
const REFUSAL_CODES: [ErrorCode; 12] = [
    ErrorCode::MissingKey,
    ErrorCode::InvalidKey,
    ErrorCode::KeyDisabled,
    ErrorCode::ScopeMissing,
    ErrorCode::UriTooLong,
    ErrorCode::HeadersTooLarge,
    ErrorCode::PayloadTooLarge,
    ErrorCode::RateLimited,
    ErrorCode::ConcurrencyLimited,
    ErrorCode::BudgetExhausted,
    ErrorCode::JobsLimited,
    ErrorCode::SessionsLimited,
];

/// Registers at zero every counter whose label values are known before any
/// event, the scheduler's and the pool's included. A Prometheus series is
/// born with its first sample, and `increase()` never counts that one: a
/// webhook that failed for good once was a series born at 1, which
/// `KageWebhookFailing` could not see (F110). A counter with a label that
/// arrives with the event (a domain, a route's status) is still born with
/// it; the rule and the panels that count blocks read the counter against
/// its value an hour earlier instead. Called by [`install`]; without a
/// recorder it does nothing.
pub fn register() {
    kage_scheduler::metrics::register();
    kage_proxy::pool::register_metrics();
    for event in WebhookEvent::ALL.iter().copied() {
        for result in WEBHOOK_RESULTS {
            metrics::counter!(
                "kage_webhook_deliveries_total",
                "event" => event.as_str(),
                "result" => result,
            )
            .increment(0);
        }
    }
    for kind in JobKind::ALL.iter().copied() {
        for level in Level::ALL
            .into_iter()
            .map(Level::label)
            .chain([MIXED_LEVELS])
        {
            metrics::counter!(
                "kage_jobs_accepted_total",
                "job_type" => kind.as_str(),
                "level" => level,
            )
            .increment(0);
        }
        for state in JOB_END_STATES {
            metrics::counter!(
                "kage_jobs_finished_total",
                "job_type" => kind.as_str(),
                "state" => state.as_str(),
            )
            .increment(0);
        }
        for state in ITEM_END_STATES {
            for level in Level::ALL {
                metrics::counter!(
                    "kage_job_items_total",
                    "job_type" => kind.as_str(),
                    "state" => state.as_str(),
                    "level" => level.label(),
                )
                .increment(0);
            }
        }
    }
    for reached in ReachedField::ALL {
        metrics::counter!("kage_crawl_pages_total", "reached" => reached.as_str()).increment(0);
    }
    for reason in kage_crawl::scope::Skip::ALL
        .into_iter()
        .map(kage_crawl::scope::Skip::as_str)
        .chain(CRAWL_FRONTIER_REASONS)
    {
        metrics::counter!("kage_crawl_skipped_total", "reason" => reason).increment(0);
    }
    for kind in CRAWL_DUPLICATE_KINDS {
        metrics::counter!("kage_crawl_duplicates_total", "kind" => kind).increment(0);
    }
    for code in REFUSAL_CODES {
        metrics::counter!("kage_api_refusals_total", "code" => code.as_str()).increment(0);
    }
}

/// A recorder that is not installed, and its handle: for a test, which
/// records into it with `metrics::with_local_recorder`.
///
/// # Errors
///
/// Fails when the exporter cannot be built.
pub fn local() -> Result<(PrometheusRecorder, MetricsHandle), BuildError> {
    let recorder = builder()?.build_recorder();
    let handle = MetricsHandle(recorder.handle());
    Ok((recorder, handle))
}

/// Says what the API's series mean (`# HELP`).
fn describe() {
    metrics::describe_counter!(
        "kage_api_requests_total",
        "Requests the API answered, by route, method and status"
    );
    metrics::describe_histogram!(
        "kage_api_request_duration_seconds",
        metrics::Unit::Seconds,
        "Time from a request's head to its answer's head"
    );
    metrics::describe_gauge!(
        "kage_api_requests_in_flight",
        "Requests the API is working on"
    );
    metrics::describe_counter!(
        "kage_api_refusals_total",
        "Requests refused for the key, its scope, its limits or the request's head, by error code"
    );
    metrics::describe_gauge!(
        "kage_server_lock_held",
        "1 while the latest look found this server holding its database's lock (ADR 0005)"
    );
    metrics::describe_gauge!(
        "kage_server_lock_confirmed_timestamp_seconds",
        metrics::Unit::Seconds,
        "When this server last saw its database's lock held, as a Unix time"
    );
    metrics::describe_counter!(
        "kage_crawl_pages_total",
        "Pages crawls read, by how they were reached: typed, click, back_click, referer"
    );
    metrics::describe_counter!(
        "kage_crawl_skipped_total",
        "Addresses crawls came to know and did not read, by reason"
    );
    metrics::describe_counter!(
        "kage_crawl_duplicates_total",
        "Pages crawls read that repeat a page read before, by kind: exact, near"
    );
    metrics::describe_counter!(
        "kage_cache_requests_total",
        "What the response cache did for a request: hit, miss, stored, bypass"
    );
    metrics::describe_counter!(
        "kage_robots_requests_total",
        "What came of asking for a robots.txt: file, missing, unreachable, not_asked, no_scout"
    );
    metrics::describe_counter!(
        "kage_robots_denied_total",
        "Fetches that ended robots_denied, by reason"
    );
    metrics::describe_histogram!(
        "kage_extract_duration_seconds",
        metrics::Unit::Seconds,
        "Time to read a page's document: its links, its text, its extraction"
    );
    metrics::describe_gauge!("kage_persona_state", "Personas by state");
    metrics::describe_gauge!(
        "kage_selftest_score",
        "Score of the latest browser self-test of each live persona; none when it read no page"
    );
}

/// Counts a request the API answered.
pub(crate) fn request(route: &str, method: &str, status: u16, took: Duration) {
    metrics::counter!(
        "kage_api_requests_total",
        "route" => route.to_owned(),
        "method" => method.to_owned(),
        "status" => status.to_string(),
    )
    .increment(1);
    metrics::histogram!(
        "kage_api_request_duration_seconds",
        "route" => route.to_owned(),
        "method" => method.to_owned(),
    )
    .record(took.as_secs_f64());
}

/// Moves the number of requests in flight.
pub(crate) fn in_flight(change: f64) {
    metrics::gauge!("kage_api_requests_in_flight").increment(change);
}

/// One request the API is working on, from its first layer until its
/// answer is made or its client hangs up: the future that holds it is
/// then dropped before its end, and the request is no longer in flight
/// all the same (F128: the gauge only ever rose for a client that left).
#[derive(Debug)]
pub(crate) struct InFlight(());

impl InFlight {
    /// Counts a request as in flight until what is returned is dropped.
    pub(crate) fn begin() -> Self {
        in_flight(1.0);
        Self(())
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        in_flight(-1.0);
    }
}

/// What the server knows of its database's lock (ADR 0005, F174; QA round
/// three lock-02): `kage_server_lock_held` is 1 while the latest look
/// found the lock held and 0 from a look that did not until it is held
/// again; `kage_server_lock_confirmed_timestamp_seconds` is when it was
/// last seen held. A server cut off from its database keeps the timestamp
/// of its last confirmation, and the metrics listener serves it all the
/// while: its age tells an operator, before the server stops by itself,
/// that it cannot confirm the lock (QA round four lock-03).
pub fn server_lock(held: bool, at: chrono::DateTime<chrono::Utc>) {
    metrics::gauge!("kage_server_lock_held").set(if held { 1.0 } else { 0.0 });
    if held {
        // Milliseconds are what a timestamp of the text format needs.
        #[allow(clippy::cast_precision_loss)]
        let seconds = at.timestamp_millis() as f64 / 1000.0;
        metrics::gauge!("kage_server_lock_confirmed_timestamp_seconds").set(seconds);
    }
}

/// Counts a request that was refused for the key, its scope, its limits or
/// its head.
pub(crate) fn refusal(code: &'static str) {
    metrics::counter!("kage_api_refusals_total", "code" => code).increment(1);
}

/// One gauge line of the text format. Label values are escaped as the
/// format asks.
fn gauge_line(out: &mut String, name: &str, labels: &[(&str, &str)], value: f64) {
    use fmt::Write as _;

    out.push_str(name);
    if !labels.is_empty() {
        out.push('{');
        for (index, (label, text)) in labels.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            let escaped = text
                .replace('\\', "\\\\")
                .replace('"', "\\\"")
                .replace('\n', "\\n");
            // Writing to a String cannot fail.
            let _ = write!(out, "{label}=\"{escaped}\"");
        }
        out.push('}');
    }
    let _ = writeln!(out, " {value}");
}

/// A gauge family read from the store at scrape time, as text.
pub(crate) fn gauge_family(name: &str, help: &str, samples: &[(Vec<(&str, &str)>, f64)]) -> String {
    let mut out = format!("# HELP {name} {help}\n# TYPE {name} gauge\n");
    for (labels, value) in samples {
        gauge_line(&mut out, name, labels, *value);
    }
    out
}

/// The metric family a line of the text format belongs to: the name after
/// `# HELP` or `# TYPE`, or a sample's name without the suffix a histogram
/// or a summary gives it.
fn family_of<'a>(line: &'a str, known: &BTreeMap<String, Vec<String>>) -> Option<&'a str> {
    let line = line.trim_start();
    if let Some(rest) = line
        .strip_prefix("# HELP ")
        .or_else(|| line.strip_prefix("# TYPE "))
    {
        return rest.split_whitespace().next();
    }
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let name = line
        .split(|character: char| character == '{' || character.is_whitespace())
        .next()?;
    if known.contains_key(name) {
        return Some(name);
    }
    for suffix in ["_bucket", "_sum", "_count", "_total", "_created"] {
        if let Some(base) = name.strip_suffix(suffix)
            && known.contains_key(base)
        {
            return Some(base);
        }
    }
    Some(name)
}

/// Merges expositions in the text format into one: the lines of a family
/// stay together, and a family that several of them have is described
/// once. The format allows one `TYPE` line per name, so the sidecars' two
/// expositions cannot simply be written one after the other.
pub(crate) fn merge(expositions: &[String]) -> String {
    let mut families: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    for exposition in expositions {
        for line in exposition.lines() {
            let Some(family) = family_of(line, &families).map(str::to_owned) else {
                continue;
            };
            let lines = families.entry(family.clone()).or_insert_with(|| {
                order.push(family);
                Vec::new()
            });
            let described = line.trim_start().starts_with('#');
            // The first description of a family stands.
            if described
                && lines.iter().any(|known| {
                    known
                        .split_whitespace()
                        .take(2)
                        .eq(line.split_whitespace().take(2))
                })
            {
                continue;
            }
            lines.push(line.to_owned());
        }
    }
    let mut merged = String::new();
    for family in order {
        let Some(lines) = families.get(&family) else {
            continue;
        };
        // Descriptions first, then the samples in the order they came.
        for line in lines
            .iter()
            .filter(|line| line.trim_start().starts_with('#'))
        {
            merged.push_str(line);
            merged.push('\n');
        }
        for line in lines
            .iter()
            .filter(|line| !line.trim_start().starts_with('#'))
        {
            merged.push_str(line);
            merged.push('\n');
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{gauge_family, local, merge, refusal, register, request, server_lock};

    #[test]
    fn the_server_lock_says_whether_it_is_held_and_since_when() {
        // QA round three lock-02: no series said a lock was lost.
        let (recorder, handle) = local().unwrap();
        let first = chrono::DateTime::from_timestamp(1_800_000_000, 500_000_000).unwrap();
        metrics::with_local_recorder(&recorder, || server_lock(true, first));
        let text = handle.render();
        assert!(text.contains("kage_server_lock_held 1"), "{text}");
        assert!(
            text.contains("kage_server_lock_confirmed_timestamp_seconds 1800000000.5"),
            "{text}"
        );
        // A look that did not find it: held is 0, and the last moment it
        // was seen held stays.
        let later = first + chrono::TimeDelta::seconds(15);
        metrics::with_local_recorder(&recorder, || server_lock(false, later));
        let text = handle.render();
        assert!(text.contains("kage_server_lock_held 0"), "{text}");
        assert!(
            text.contains("kage_server_lock_confirmed_timestamp_seconds 1800000000.5"),
            "{text}"
        );
    }

    #[test]
    fn every_counter_whose_labels_are_known_exists_from_zero() {
        let (recorder, handle) = local().unwrap();
        metrics::with_local_recorder(&recorder, register);
        let text = handle.render();
        let zeros = |family: &str| {
            let head = format!("{family}{{");
            text.lines()
                .filter(|line| line.starts_with(&head) && line.ends_with(" 0"))
                .count()
        };
        for (family, expected) in [
            // Three events, three results.
            ("kage_webhook_deliveries_total", 3 * 3),
            // Three kinds; four levels and `mixed`.
            ("kage_jobs_accepted_total", 3 * 5),
            // Three kinds, four states a job ends in.
            ("kage_jobs_finished_total", 3 * 4),
            // Three kinds, three states an item ends in, four levels.
            ("kage_job_items_total", 3 * 3 * 4),
            ("kage_crawl_pages_total", 4),
            // Six reasons of the scope, three of the frontier.
            ("kage_crawl_skipped_total", 9),
            ("kage_crawl_duplicates_total", 2),
            ("kage_api_refusals_total", 12),
            // Eleven reasons of the planner's (`server_errors` and
            // `crawl_delay` since level0-02, `level_unavailable` since level
            // 1, ADR 0017, `known_as_plain_exit` since F74);
            // and the pipeline's `session_persona_conflict` (the review of
            // #123, L1).
            ("kage_scheduler_refusals_total", 12),
            // Up and down, through the pool and the host.
            ("kage_bandwidth_bytes_total", 4),
            ("kage_cache_requests_total", 5),
            ("kage_robots_requests_total", 5),
            ("kage_robots_denied_total", 5),
            ("kage_replacements_total", 3),
        ] {
            assert_eq!(zeros(family), expected, "{family}\n{text}");
        }
        // The series the alert rules and the dashboards read.
        for line in [
            "kage_webhook_deliveries_total{event=\"job.completed\",result=\"failed\"} 0",
            "kage_scheduler_refusals_total{reason=\"domain_paused\"} 0",
            "kage_scheduler_refusals_total{reason=\"server_errors\"} 0",
            "kage_scheduler_refusals_total{reason=\"crawl_delay\"} 0",
            "kage_scheduler_refusals_total{reason=\"session_persona_conflict\"} 0",
            "kage_bandwidth_bytes_total{direction=\"down\",egress=\"pool\"} 0",
            "kage_api_refusals_total{code=\"rate_limited\"} 0",
            "kage_api_refusals_total{code=\"jobs_limited\"} 0",
            "kage_api_refusals_total{code=\"sessions_limited\"} 0",
            "kage_replacements_total{reason=\"unreachable\"} 0",
            "kage_jobs_accepted_total{job_type=\"batch\",level=\"mixed\"} 0",
            "kage_job_items_total{job_type=\"crawl\",state=\"failed\",level=\"3\"} 0",
            "kage_crawl_skipped_total{reason=\"robots_denied\"} 0",
            "kage_crawl_pages_total{reached=\"back_click\"} 0",
        ] {
            assert!(text.contains(line), "{line}\n{text}");
        }
        // A label that arrives with the event cannot be registered.
        for family in [
            "kage_attempts_total",
            "kage_requests_total",
            "kage_api_requests_total",
        ] {
            assert!(!text.contains(family), "{family}\n{text}");
        }
        // The first event is a change from zero, not the birth of a series.
        metrics::with_local_recorder(&recorder, || {
            metrics::counter!(
                "kage_webhook_deliveries_total",
                "event" => "job.completed",
                "result" => "failed",
            )
            .increment(1);
        });
        assert!(handle.render().contains(
            "kage_webhook_deliveries_total{event=\"job.completed\",result=\"failed\"} 1"
        ));
    }

    #[test]
    fn what_the_facade_records_is_rendered_as_prometheus_text() {
        let (recorder, handle) = local().unwrap();

        metrics::with_local_recorder(&recorder, || {
            request("/v1/fetch", "POST", 200, Duration::from_millis(1800));
            request("/v1/fetch", "POST", 200, Duration::from_millis(40));
            request("/v1/fetch", "POST", 429, Duration::from_millis(1));
            refusal("rate_limited");
            metrics::counter!("kage_requests_total", "domain" => "example.org", "render" => "browser", "outcome" => "ok", "vendor" => "").increment(1);
        });
        let text = handle.render();

        assert!(
            text.contains(
                "kage_api_requests_total{route=\"/v1/fetch\",method=\"POST\",status=\"200\"} 2"
            ),
            "{text}"
        );
        assert!(text.contains("status=\"429\"} 1"), "{text}");
        assert!(text.contains("kage_api_refusals_total{code=\"rate_limited\"} 1"));
        // A duration is a histogram with buckets, not a summary.
        assert!(text.contains("# TYPE kage_api_request_duration_seconds histogram"));
        assert!(
            text.contains(
                "kage_api_request_duration_seconds_bucket{route=\"/v1/fetch\",method=\"POST\",le=\"2.5\"} 3"
            ),
            "{text}"
        );
        assert!(text.contains("kage_requests_total{"));
        // Upkeep keeps what was recorded.
        handle.upkeep();
        assert!(handle.render().contains("kage_api_refusals_total"));
        assert_eq!(format!("{handle:?}"), "MetricsHandle");
    }

    #[test]
    fn a_family_read_from_the_store_is_described_and_escaped() {
        let text = gauge_family(
            "kage_persona_state",
            "Personas by state",
            &[
                (vec![("state", "active")], 18.0),
                (vec![("state", "cooling")], 2.0),
            ],
        );
        assert_eq!(
            text,
            "# HELP kage_persona_state Personas by state\n# TYPE kage_persona_state gauge\n\
             kage_persona_state{state=\"active\"} 18\nkage_persona_state{state=\"cooling\"} 2\n"
        );

        let odd = gauge_family("x", "h", &[(vec![("a", "q\"uo\\te\nd")], 1.5)]);
        assert!(odd.ends_with("x{a=\"q\\\"uo\\\\te\\nd\"} 1.5\n"), "{odd}");
        assert_eq!(
            gauge_family("n", "h", &[(Vec::new(), 0.25)]),
            "# HELP n h\n# TYPE n gauge\nn 0.25\n"
        );
    }

    #[test]
    fn the_sidecars_expositions_merge_into_one_family_each() {
        let chromium = "# HELP sidecar_contexts_open Open contexts\n\
                        # TYPE sidecar_contexts_open gauge\n\
                        sidecar_contexts_open{engine=\"chromium\"} 2\n\
                        # HELP sidecar_navigation_duration_seconds Navigation time\n\
                        # TYPE sidecar_navigation_duration_seconds histogram\n\
                        sidecar_navigation_duration_seconds_bucket{engine=\"chromium\",le=\"1\"} 4\n\
                        sidecar_navigation_duration_seconds_sum{engine=\"chromium\"} 9.5\n\
                        sidecar_navigation_duration_seconds_count{engine=\"chromium\"} 4\n"
            .to_owned();
        let firefox = "# HELP sidecar_contexts_open Open contexts\n\
                       # TYPE sidecar_contexts_open gauge\n\
                       sidecar_contexts_open{engine=\"firefox\"} 1\n\
                       # HELP sidecar_navigation_duration_seconds Navigation time\n\
                       # TYPE sidecar_navigation_duration_seconds histogram\n\
                       sidecar_navigation_duration_seconds_bucket{engine=\"firefox\",le=\"1\"} 1\n\
                       sidecar_navigation_duration_seconds_sum{engine=\"firefox\"} 0.5\n\
                       sidecar_navigation_duration_seconds_count{engine=\"firefox\"} 1\n"
            .to_owned();
        let own = "# TYPE kage_requests_total counter\nkage_requests_total{outcome=\"ok\"} 3\n\n"
            .to_owned();

        let merged = merge(&[own, chromium, firefox]);

        // One TYPE line per family, and a family's lines are together.
        for family in [
            "kage_requests_total",
            "sidecar_contexts_open",
            "sidecar_navigation_duration_seconds",
        ] {
            assert_eq!(
                merged.matches(&format!("# TYPE {family} ")).count(),
                1,
                "{family}\n{merged}"
            );
        }
        assert_eq!(merged.matches("# HELP sidecar_contexts_open ").count(), 1);
        let lines: Vec<&str> = merged.lines().collect();
        let at = |needle: &str| lines.iter().position(|line| line.contains(needle)).unwrap();
        assert_eq!(
            at("sidecar_contexts_open{engine=\"firefox\"}"),
            at("sidecar_contexts_open{engine=\"chromium\"}") + 1
        );
        assert!(
            at("sidecar_navigation_duration_seconds_count{engine=\"firefox\"}")
                > at("# TYPE sidecar_navigation_duration_seconds histogram")
        );
        assert!(
            at("# TYPE sidecar_navigation_duration_seconds histogram")
                > at("sidecar_contexts_open{engine=\"firefox\"}")
        );
        assert_eq!(lines.len(), 14);
        assert_eq!(merge(&[]), "");
    }
}
