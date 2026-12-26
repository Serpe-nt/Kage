//! Operator alerts: conditions that need a human, raised by any subsystem
//! and delivered through an [`AlertSink`].
//!
//! A policy file that fails validation on reload raises one (spec §17), and
//! so do the proxy pool (spec §7), the self-tests, a browser major without
//! an http profile, a persona that could not be generated, a paused domain
//! and the bandwidth budget.

use std::sync::{Mutex, PoisonError};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::domain::SubjectKind;
use crate::ids::PersonaId;

/// How urgent an alert is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertSeverity {
    /// Worth recording; no action needed.
    Info,
    /// Degraded but working; look at it soon.
    Warning,
    /// Something is not working as configured; act now.
    Critical,
}

impl AlertSeverity {
    /// The stable lowercase name used in logs and the store.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warning => "warning",
            Self::Critical => "critical",
        }
    }
}

/// What an alert is about. The name is stable: dashboards and alert rules
/// match on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum AlertKind {
    /// A policy file changed on disk but failed to parse or validate. The
    /// last good policy stays in force.
    PolicyReloadFailed,
    /// A proxy let the host's own address through. The proxy is parked in
    /// backoff.
    ProxyLeak,
    /// At least one proxy leaked the host address: nothing may be fetched
    /// until a probe through that proxy shows a distinct exit address again
    /// or an operator clears the flag.
    EgressUnsafe,
    /// A geo lookup placed a proxy's exit address in another country than
    /// the provider states, or than the operator declared, twice in a row.
    ProxyGeoMismatch,
    /// A proxy's probe saw the exit address of another live proxy: two
    /// personas would share one address (decision D6). The later proxy
    /// carries nothing until the operator fixes the list.
    ProxyExitShared,
    /// The reputation provider scored a proxy's address as bad.
    ProxyReputationBad,
    /// The reputation provider classifies a residential proxy's address as
    /// data center or hosting space.
    ReputationUsageTypeSuspicious,
    /// A proxy qualifies for replacement but this month's budget, or the
    /// plan's own quota, is used up. The proxy stays where it is.
    ReplacementBudgetExhausted,
    /// A replacement could not be requested or the provider failed it.
    ReplacementFailed,
    /// More than half of the pool failed its latest probe at once: the
    /// cause is on the path, not in the addresses. Failure counters are
    /// frozen while it lasts.
    PoolOutageSuspected,
    /// A quarter or more of the pool is unusable (spec risk R4).
    PoolCapacityLow,
    /// The provider's list came back empty or much shorter than the known
    /// pool. Nothing was retired on its word.
    ProviderListSuspect,
    /// The provider replaced a proxy by itself.
    ProviderReplacedProxy,
    /// The provider account is set to replace proxies automatically, so an
    /// address can change without Kage deciding it.
    ProviderAutoReplaceEnabled,
    /// The provider account needs attention: paused, throttled, replacement
    /// quota used up, or fewer proxies than the plan promises.
    ProviderAccount,
    /// The provider API could not be reached or refused the request.
    ProviderSyncFailed,
    /// The declared proxy list's file changed and does not parse, or cannot
    /// be read: the last good list stays in force.
    StaticListInvalid,
    /// The host's own public address could not be learned, so the leak
    /// check cannot run.
    HostIpUnknown,
    /// There is no emulation profile for an engine's browser major, so its
    /// personas cannot use the http path (spec risk R7).
    HttpProfileMissing,
    /// The fingerprint self-test of the http path saw another JA4, HTTP/2
    /// fingerprint or header order than the one recorded for the profile.
    HttpSelftestFailed,
    /// The self-test of the browser path found an automation flag or an
    /// identity that contradicts the persona. The persona is cooling until
    /// a self-test passes.
    BrowserSelftestFailed,
    /// A proxy is usable but no persona could be generated for it: the
    /// engine's sidecar refused or could not be reached. Nothing can be
    /// fetched through that proxy until one exists; the manager tries
    /// again.
    PersonaGenerationFailed,
    /// The blocks of a domain reached its breaker's threshold: the domain
    /// is paused and every request for it is answered at once (spec §8.3).
    DomainPaused,
    /// A share of the proxy plan's bandwidth for the billing term is used
    /// (decision D5). Raised once per term.
    BandwidthBudgetWarning,
    /// The proxy plan's bandwidth for the billing term is used up. With the
    /// hard stop on, nothing is fetched until the term ends or the cap is
    /// raised. Raised once per term.
    BandwidthBudgetExhausted,
}

impl AlertKind {
    /// Every kind, in declaration order.
    pub const ALL: &'static [Self] = &[
        Self::PolicyReloadFailed,
        Self::ProxyLeak,
        Self::EgressUnsafe,
        Self::ProxyGeoMismatch,
        Self::ProxyExitShared,
        Self::ProxyReputationBad,
        Self::ReputationUsageTypeSuspicious,
        Self::ReplacementBudgetExhausted,
        Self::ReplacementFailed,
        Self::PoolOutageSuspected,
        Self::PoolCapacityLow,
        Self::ProviderListSuspect,
        Self::ProviderReplacedProxy,
        Self::ProviderAutoReplaceEnabled,
        Self::ProviderAccount,
        Self::ProviderSyncFailed,
        Self::StaticListInvalid,
        Self::HostIpUnknown,
        Self::HttpProfileMissing,
        Self::HttpSelftestFailed,
        Self::BrowserSelftestFailed,
        Self::PersonaGenerationFailed,
        Self::DomainPaused,
        Self::BandwidthBudgetWarning,
        Self::BandwidthBudgetExhausted,
    ];

    /// The stable `snake_case` name used in logs and the store.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PolicyReloadFailed => "policy_reload_failed",
            Self::ProxyLeak => "proxy_leak",
            Self::EgressUnsafe => "egress_unsafe",
            Self::ProxyGeoMismatch => "proxy_geo_mismatch",
            Self::ProxyExitShared => "proxy_exit_shared",
            Self::ProxyReputationBad => "proxy_reputation_bad",
            Self::ReputationUsageTypeSuspicious => "reputation_usage_type_suspicious",
            Self::ReplacementBudgetExhausted => "replacement_budget_exhausted",
            Self::ReplacementFailed => "replacement_failed",
            Self::PoolOutageSuspected => "pool_outage_suspected",
            Self::PoolCapacityLow => "pool_capacity_low",
            Self::ProviderListSuspect => "provider_list_suspect",
            Self::ProviderReplacedProxy => "provider_replaced_proxy",
            Self::ProviderAutoReplaceEnabled => "provider_auto_replace_enabled",
            Self::ProviderAccount => "provider_account",
            Self::ProviderSyncFailed => "provider_sync_failed",
            Self::StaticListInvalid => "static_list_invalid",
            Self::HostIpUnknown => "host_ip_unknown",
            Self::HttpProfileMissing => "http_profile_missing",
            Self::HttpSelftestFailed => "http_selftest_failed",
            Self::BrowserSelftestFailed => "browser_selftest_failed",
            Self::PersonaGenerationFailed => "persona_generation_failed",
            Self::DomainPaused => "domain_paused",
            Self::BandwidthBudgetWarning => "bandwidth_budget_warning",
            Self::BandwidthBudgetExhausted => "bandwidth_budget_exhausted",
        }
    }
}

/// One alert event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Alert {
    /// What happened.
    pub kind: AlertKind,
    /// How urgent it is.
    pub severity: AlertSeverity,
    /// One sentence for a human. Never contains secrets.
    pub message: String,
    /// Structured context, for example the file and the validation error.
    pub details: serde_json::Value,
    /// The one thing the alert is about, for example a proxy id. `None`
    /// when it concerns a whole subsystem.
    #[serde(default)]
    pub subject: Option<Uuid>,
    /// What kind of thing [`Self::subject`] is, when the alert's kind does
    /// not already say: a self-test fails for a persona, or for the proxy
    /// a stand-in ran through.
    #[serde(default)]
    pub subject_kind: Option<SubjectKind>,
    /// When it was raised.
    pub at: Timestamp,
}

impl Alert {
    /// Builds an alert stamped with the current time.
    pub fn new(
        kind: AlertKind,
        severity: AlertSeverity,
        message: impl Into<String>,
        details: serde_json::Value,
    ) -> Self {
        Self {
            kind,
            severity,
            message: message.into(),
            details,
            subject: None,
            subject_kind: None,
            at: Timestamp::now(),
        }
    }

    /// Names the one thing the alert is about.
    #[must_use]
    pub fn about(mut self, subject: impl Into<Uuid>) -> Self {
        self.subject = Some(subject.into());
        self
    }

    /// Names the persona the alert is about.
    #[must_use]
    pub fn about_persona(mut self, persona: PersonaId) -> Self {
        self.subject = Some(persona.as_uuid());
        self.subject_kind = Some(SubjectKind::Persona);
        self
    }

    /// Stamps the alert with a given time instead of the current one.
    #[must_use]
    pub fn at(mut self, at: Timestamp) -> Self {
        self.at = at;
        self
    }
}

/// Receives alerts. Implementations must not block for long: `raise` is
/// called from whichever thread noticed the problem.
pub trait AlertSink: Send + Sync {
    /// Delivers one alert.
    fn raise(&self, alert: Alert);
}

impl<F> AlertSink for F
where
    F: Fn(Alert) + Send + Sync,
{
    fn raise(&self, alert: Alert) {
        self(alert);
    }
}

/// Writes every alert to the log, at a level that follows its severity.
#[derive(Debug, Clone, Copy, Default)]
pub struct TracingAlertSink;

impl AlertSink for TracingAlertSink {
    fn raise(&self, alert: Alert) {
        let kind = alert.kind.as_str();
        let subject = alert.subject.map(|subject| subject.to_string());
        let subject = subject.as_deref().unwrap_or("");
        let (details, hidden) = for_the_log(&alert.details);
        match alert.severity {
            AlertSeverity::Info => {
                tracing::info!(alert = kind, subject, %details, "{}", alert.message);
            }
            AlertSeverity::Warning => {
                tracing::warn!(alert = kind, subject, %details, "{}", alert.message);
            }
            AlertSeverity::Critical => {
                tracing::error!(alert = kind, subject, %details, "{}", alert.message);
            }
        }
        if hidden {
            tracing::debug!(alert = kind, subject, details = %alert.details, "the alert's addresses");
        }
    }
}

/// The keys of an alert's details that name a proxy's address: the host and
/// port it is reached at, the address it leaves by, and the one its provider
/// put in its place.
const ADDRESS_KEYS: [&str; 4] = ["host", "port", "exit_ip", "replaced_with"];

/// What is put in place of an address in a log line.
pub const REDACTED: &str = "[redacted]";

/// An alert's details as they go into a log line at INFO and above: every
/// proxy address ([`ADDRESS_KEYS`], at any depth) replaced by
/// [`REDACTED`], since a log may be public (the nightly's on GitHub,
/// F153) and the addresses are the operator's. The alert keeps them where
/// it is stored and served; the log has them at DEBUG. Also says whether
/// anything was replaced.
pub fn for_the_log(details: &serde_json::Value) -> (serde_json::Value, bool) {
    fn walk(value: &mut serde_json::Value, hidden: &mut bool) {
        match value {
            serde_json::Value::Object(map) => {
                for (key, value) in map.iter_mut() {
                    if ADDRESS_KEYS.contains(&key.as_str()) && !value.is_null() {
                        *value = serde_json::Value::String(REDACTED.to_owned());
                        *hidden = true;
                    } else {
                        walk(value, hidden);
                    }
                }
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    walk(item, hidden);
                }
            }
            _ => {}
        }
    }
    let mut copy = details.clone();
    let mut hidden = false;
    walk(&mut copy, &mut hidden);
    (copy, hidden)
}

/// Keeps alerts in memory. Used by tests and by `kage config check`, which
/// reports problems itself instead of logging them.
#[derive(Debug, Default)]
pub struct MemoryAlertSink {
    alerts: Mutex<Vec<Alert>>,
}

impl MemoryAlertSink {
    /// An empty sink.
    pub fn new() -> Self {
        Self::default()
    }

    /// Every alert raised so far, oldest first.
    pub fn alerts(&self) -> Vec<Alert> {
        self.alerts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The kinds of the alerts raised so far, oldest first.
    pub fn kinds(&self) -> Vec<AlertKind> {
        self.alerts().into_iter().map(|alert| alert.kind).collect()
    }
}

impl AlertSink for MemoryAlertSink {
    fn raise(&self, alert: Alert) {
        self.alerts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(alert);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use serde_json::json;

    use super::{Alert, AlertKind, AlertSeverity, AlertSink, MemoryAlertSink, TracingAlertSink};
    use crate::domain::SubjectKind;
    use crate::ids::{PersonaId, ProxyId};

    fn sample(severity: AlertSeverity) -> Alert {
        Alert::new(
            AlertKind::PolicyReloadFailed,
            severity,
            "policy reload failed",
            json!({ "file": "domains.yaml" }),
        )
    }

    #[test]
    fn names_are_stable() {
        let names: Vec<&str> = AlertKind::ALL.iter().map(|kind| kind.as_str()).collect();
        assert_eq!(
            names,
            [
                "policy_reload_failed",
                "proxy_leak",
                "egress_unsafe",
                "proxy_geo_mismatch",
                "proxy_exit_shared",
                "proxy_reputation_bad",
                "reputation_usage_type_suspicious",
                "replacement_budget_exhausted",
                "replacement_failed",
                "pool_outage_suspected",
                "pool_capacity_low",
                "provider_list_suspect",
                "provider_replaced_proxy",
                "provider_auto_replace_enabled",
                "provider_account",
                "provider_sync_failed",
                "static_list_invalid",
                "host_ip_unknown",
                "http_profile_missing",
                "http_selftest_failed",
                "browser_selftest_failed",
                "persona_generation_failed",
                "domain_paused",
                "bandwidth_budget_warning",
                "bandwidth_budget_exhausted",
            ]
        );
        // The serialized name is the stable name.
        for kind in AlertKind::ALL {
            assert_eq!(
                serde_json::to_value(kind).unwrap(),
                serde_json::Value::from(kind.as_str())
            );
        }
        assert_eq!(AlertSeverity::Info.as_str(), "info");
        assert_eq!(AlertSeverity::Warning.as_str(), "warning");
        assert_eq!(AlertSeverity::Critical.as_str(), "critical");
        assert!(AlertSeverity::Critical > AlertSeverity::Warning);

        let json = serde_json::to_value(sample(AlertSeverity::Critical)).unwrap();
        assert_eq!(json["kind"], "policy_reload_failed");
        assert_eq!(json["severity"], "critical");
        assert_eq!(json["details"]["file"], "domains.yaml");
        assert!(json["subject"].is_null());
    }

    #[test]
    fn an_alert_can_name_its_subject_and_its_time() {
        let proxy = ProxyId::new();
        let at = jiff::Timestamp::now() - jiff::SignedDuration::from_hours(1);

        let alert = sample(AlertSeverity::Warning).about(proxy).at(at);

        assert_eq!(alert.subject, Some(proxy.as_uuid()));
        assert_eq!(alert.subject_kind, None);
        assert_eq!(alert.at, at);

        let persona = PersonaId::new();
        let alert = sample(AlertSeverity::Warning).about_persona(persona);
        assert_eq!(alert.subject, Some(persona.as_uuid()));
        assert_eq!(alert.subject_kind, Some(SubjectKind::Persona));
        let json = serde_json::to_value(&alert).unwrap();
        assert_eq!(json["subject_kind"], "persona");
    }

    #[test]
    fn memory_sink_keeps_alerts_in_order() {
        let sink = MemoryAlertSink::new();

        sink.raise(sample(AlertSeverity::Warning));
        sink.raise(sample(AlertSeverity::Critical));

        let alerts = sink.alerts();
        assert_eq!(alerts.len(), 2);
        assert_eq!(alerts[0].severity, AlertSeverity::Warning);
        assert_eq!(alerts[1].severity, AlertSeverity::Critical);
        assert_eq!(
            sink.kinds(),
            [AlertKind::PolicyReloadFailed, AlertKind::PolicyReloadFailed]
        );
    }

    #[test]
    fn closures_are_sinks() {
        let count = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&count);
        let sink: Box<dyn AlertSink> = Box::new(move |_alert: Alert| {
            counter.fetch_add(1, Ordering::SeqCst);
        });

        sink.raise(sample(AlertSeverity::Info));

        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn tracing_sink_accepts_every_severity() {
        let sink = TracingAlertSink;
        for severity in [
            AlertSeverity::Info,
            AlertSeverity::Warning,
            AlertSeverity::Critical,
        ] {
            sink.raise(sample(severity));
            sink.raise(sample(severity).about(ProxyId::new()));
        }
    }

    #[test]
    fn a_proxys_address_is_left_out_of_the_alerts_log_line_at_info() {
        // F153: the nightly's log is public; the addresses are the operator's.
        let details = json!({
            "host": "198.51.100.7", "port": 8080, "exit_ip": "203.0.113.9",
            "with": "01a1", "nested": [{ "host": "gw.example.net" }], "geo": { "port": null },
            "replaced_with": "198.51.100.8",
        });
        let (logged, hidden) = super::for_the_log(&details);
        assert!(hidden);
        assert_eq!(
            logged,
            json!({
                "host": "[redacted]", "port": "[redacted]", "exit_ip": "[redacted]",
                "with": "01a1", "nested": [{ "host": "[redacted]" }], "geo": { "port": null },
                "replaced_with": "[redacted]",
            })
        );
        assert_eq!(
            super::for_the_log(&json!({ "file": "x" })),
            (json!({ "file": "x" }), false)
        );

        // F215: tracing-core caches a callsite's interest for every thread.
        // While a single dispatcher is alive, a callsite registered on any
        // thread asks only that thread's default, so a test running beside
        // this one that raises an alert with no subscriber could register
        // these callsites as never wanted, and the scoped subscribers below
        // would see nothing. A second dispatcher kept alive for the test
        // makes every registration ask all of them.
        let _all_are_asked = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::new());
        let lines = Lines::default();
        let alert = Alert::new(
            AlertKind::ProxyLeak,
            AlertSeverity::Critical,
            "a leak",
            details,
        );
        let info = tracing_subscriber::fmt()
            .with_writer(lines.clone())
            .with_max_level(tracing::Level::INFO)
            .without_time()
            .finish();
        tracing::subscriber::with_default(info, || TracingAlertSink.raise(alert.clone()));
        let text = lines.text();
        assert!(text.contains("a leak"), "{text}");
        assert!(
            !text.contains("198.51.100.7") && !text.contains("8080"),
            "{text}"
        );
        assert!(
            !text.contains("203.0.113.9") && !text.contains("gw.example.net"),
            "{text}"
        );

        // At DEBUG the operator's own log has them.
        let lines = Lines::default();
        let debug = tracing_subscriber::fmt()
            .with_writer(lines.clone())
            .with_max_level(tracing::Level::DEBUG)
            .without_time()
            .finish();
        tracing::subscriber::with_default(debug, || TracingAlertSink.raise(alert));
        assert!(lines.text().contains("198.51.100.7"), "{}", lines.text());
    }

    /// Log lines written to memory.
    #[derive(Clone, Default)]
    struct Lines(Arc<std::sync::Mutex<Vec<u8>>>);

    impl Lines {
        fn text(&self) -> String {
            String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
        }
    }

    impl std::io::Write for Lines {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Lines {
        type Writer = Self;

        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }
}
