//! Proxies: one static residential IP with credentials (spec §5, §7).

use std::net::IpAddr;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use super::CountryCode;
use crate::ids::ProxyId;
use crate::macros::string_enum;
use crate::secret::{SealedSecret, Secret};

string_enum! {
    /// Where a proxy record comes from.
    pub enum ProxyProviderKind {
        /// The Webshare list and replacement API.
        Webshare => "webshare",
        /// The operator's declared list (ADR 0013).
        Static => "static",
        /// A list served at a URL (F70).
        ListUrl => "list_url",
        /// The host's own connection under `egress.mode: direct`: one row
        /// per host persona, so that each keeps its one proxy. Never
        /// synced, probed through, replaced or counted as a leak.
        Host => "host",
    }
}

impl ProxyProviderKind {
    /// Whether the country this provider gives a proxy is a declaration
    /// that the persona follows and a geo lookup only verifies (ADR 0013),
    /// rather than a statement the observed geo record overrides
    /// (Webshare's, decision D5). The operator's list, the operator's words
    /// about a list served at a URL, and the host's own rows declare.
    pub const fn declares_identity(self) -> bool {
        matches!(self, Self::Static | Self::ListUrl | Self::Host)
    }
}

/// What an operator declared about where a proxy's exit is and what its
/// persona speaks (ADR 0013): the identity its persona is made from, which
/// a geo lookup only verifies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Declaration {
    /// The country.
    pub country: CountryCode,
    /// The locale, BCP 47 with the country as region; the country's
    /// primary language when `None`.
    pub locale: Option<String>,
    /// The IANA time zone; the lookup's when it agrees on the country,
    /// else the country's main zone, when `None`.
    pub timezone: Option<String>,
}

string_enum! {
    /// How Kage talks to the proxy. SOCKS5 is unsupported in v1.
    pub enum ProxyScheme {
        /// HTTP proxy with `CONNECT`.
        Http => "http",
    }
}

string_enum! {
    /// Position of a proxy in the pool state machine (spec §7.3).
    pub enum ProxyState {
        /// Known to the provider, not yet health-checked.
        New => "new",
        /// Passing health checks.
        Healthy => "healthy",
        /// Failing some checks; still usable.
        Degraded => "degraded",
        /// Too many failures; unused until `backoff_until`.
        Backoff => "backoff",
        /// A replacement was requested from the provider.
        Replacing => "replacing",
        /// Gone for good.
        Retired => "retired",
    }
}

impl ProxyState {
    /// Whether personas on this proxy may serve requests (spec §8.2).
    pub const fn is_usable(self) -> bool {
        matches!(self, Self::Healthy | Self::Degraded)
    }

    /// Whether the proxy still belongs to the pool: every state but
    /// `retired`.
    pub const fn is_live(self) -> bool {
        !matches!(self, Self::Retired)
    }
}

/// Where a proxy is and how to log in, with the credentials opened.
///
/// It is what the pool hands to anything that must send traffic through a
/// proxy: the health probes and the http path. `Debug` prints the
/// credentials redacted.
#[derive(Debug, Clone)]
pub struct ProxyEndpoint {
    /// The proxy.
    pub id: ProxyId,
    /// Proxy host name or address.
    pub host: String,
    /// Proxy port.
    pub port: u16,
    /// Proxy user name; empty for a proxy without a login ([`Self::login`]).
    pub username: Secret,
    /// Proxy password; empty for a proxy without a login.
    pub password: Secret,
    /// Proxy protocol.
    pub scheme: ProxyScheme,
}

impl ProxyEndpoint {
    /// The user name and the password to present to the proxy; `None` for a
    /// proxy that takes none, because it knows the host by its address
    /// (F73). Whoever talks to the proxy itself sends no
    /// `Proxy-Authorization` then, rather than one with nothing in it.
    pub fn login(&self) -> Option<(&Secret, &Secret)> {
        (!self.username.is_empty() || !self.password.is_empty())
            .then_some((&self.username, &self.password))
    }

    /// The proxy as a URL without credentials, for example
    /// `http://198.51.100.10:8080`. An IPv6 address is bracketed.
    pub fn url(&self) -> String {
        if self.host.contains(':') && !self.host.starts_with('[') {
            format!("{}://[{}]:{}", self.scheme, self.host, self.port)
        } else {
            format!("{}://{}:{}", self.scheme, self.host, self.port)
        }
    }
}

string_enum! {
    /// Why a health check counted as failed.
    pub enum HealthFailure {
        /// No echo endpoint could be read through the proxy.
        Unreachable => "unreachable",
        /// The proxy refused the credentials, or, for one that is given
        /// none, does not know the host's address.
        ProxyAuth => "proxy_auth",
        /// The exit address was the host's own address.
        Leak => "leak",
    }
}

string_enum! {
    /// Why a replacement was requested from the provider.
    pub enum ReplaceReason {
        /// Sustained failure: backoff cycles and time both ran out.
        Unreachable => "unreachable",
        /// The reputation provider scored the address as bad.
        Reputation => "reputation",
        /// An operator asked for it.
        Operator => "operator",
    }
}

/// What a geo lookup said about the exit address (spec §7.4). This observed
/// record, not the provider's, is what a persona's country, timezone and
/// locale are derived from: it is what a target's own geo database will most
/// likely agree with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeoRecord {
    /// Country of the exit address.
    pub country: CountryCode,
    /// City, when the lookup names one.
    #[serde(default)]
    pub city: Option<String>,
    /// Region or state, when the lookup names one.
    #[serde(default)]
    pub region: Option<String>,
    /// Autonomous system number, for example `AS3320`.
    #[serde(default)]
    pub asn: Option<String>,
    /// Name of the network operator.
    #[serde(default)]
    pub org: Option<String>,
    /// IANA time zone of the exit address.
    #[serde(default)]
    pub timezone: Option<String>,
    /// Where the lookup places the address, as `latitude,longitude` in
    /// decimal degrees: the centre of the city, not of a house. A persona's
    /// reported position is drawn near it.
    #[serde(default)]
    pub loc: Option<String>,
    /// The address that was looked up.
    pub ip: IpAddr,
    /// When the lookup ran.
    pub checked_at: Timestamp,
}

impl GeoRecord {
    /// The coordinates of [`Self::loc`] as degrees north and east, when the
    /// lookup gave a pair inside the globe.
    pub fn coordinates(&self) -> Option<(f64, f64)> {
        let (latitude, longitude) = self.loc.as_deref()?.split_once(',')?;
        let latitude: f64 = latitude.trim().parse().ok()?;
        let longitude: f64 = longitude.trim().parse().ok()?;
        ((-90.0..=90.0).contains(&latitude) && (-180.0..=180.0).contains(&longitude))
            .then_some((latitude, longitude))
    }

    /// Whether two records describe the same place and network. Neither the
    /// lookup time nor the coordinates are part of the comparison: a lookup
    /// service moves a city's centre by a few hundred metres now and then,
    /// which is no change of place.
    pub fn same_location(&self, other: &Self) -> bool {
        self.country == other.country
            && self.city == other.city
            && self.region == other.region
            && self.asn == other.asn
            && self.org == other.org
            && self.timezone == other.timezone
            && self.ip == other.ip
    }
}

/// What the health checks last found, stored as `last_health`. Reachability
/// is refreshed by every probe; the geo and reputation parts keep the result
/// of their own, slower lookups.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProxyHealth {
    /// When the last probe ran.
    pub checked_at: Timestamp,
    /// Whether an echo endpoint answered through the proxy.
    pub reachable: bool,
    /// Why the last probe failed.
    #[serde(default)]
    pub failure: Option<HealthFailure>,
    /// Round-trip time of the probe, including the new tunnel.
    #[serde(default)]
    pub latency_ms: Option<u32>,
    /// Of the round trip, opening the tunnel through the proxy: TCP to the
    /// proxy and the `CONNECT`. A proxy that is slow here is slow on every
    /// new connection, whatever the target.
    #[serde(default)]
    pub connect_ms: Option<u32>,
    /// Of the round trip, the TLS handshake with the echo.
    #[serde(default)]
    pub tls_ms: Option<u32>,
    /// The address the echo service saw.
    #[serde(default)]
    pub exit_ip: Option<IpAddr>,
    /// The country the geo lookup located the exit address in.
    #[serde(default)]
    pub exit_country: Option<CountryCode>,
    /// Whether `exit_country` equals the provider's country.
    #[serde(default)]
    pub country_match: Option<bool>,
    /// Whether the exit address was the host's own address. `None` when the
    /// host address is unknown, or after an operator cleared a leak.
    #[serde(default)]
    pub leak_detected: Option<bool>,
    /// The observed geo record; authoritative for persona generation.
    #[serde(default)]
    pub geo: Option<GeoRecord>,
    /// Geo lookups in a row whose country differed from the provider's.
    #[serde(default)]
    pub geo_mismatches: u32,
    /// Another live proxy whose exit address this one's probe also saw:
    /// two proxies that leave by one address would be two personas on one
    /// address (decision D6), so the later of the two carries nothing while
    /// it lasts (`proxy_exit_shared`).
    #[serde(default)]
    pub exit_shared_with: Option<ProxyId>,
    /// Abuse score from the reputation provider, 0 (clean) to 100.
    #[serde(default)]
    pub reputation_score: Option<u8>,
    /// How the reputation provider classifies the address, for example
    /// `Fixed Line ISP` or `Data Center/Web Hosting/Transit`.
    #[serde(default)]
    pub usage_type: Option<String>,
    /// When the reputation was last looked up.
    #[serde(default)]
    pub reputation_checked_at: Option<Timestamp>,
    /// Reputation lookups in a row at or above the bad score.
    #[serde(default)]
    pub reputation_bad_lookups: u32,
}

impl ProxyHealth {
    /// A record with nothing known but the time and reachability.
    pub fn new(checked_at: Timestamp, reachable: bool) -> Self {
        Self {
            checked_at,
            reachable,
            failure: None,
            latency_ms: None,
            connect_ms: None,
            tls_ms: None,
            exit_ip: None,
            exit_country: None,
            country_match: None,
            leak_detected: None,
            geo: None,
            geo_mismatches: 0,
            exit_shared_with: None,
            reputation_score: None,
            usage_type: None,
            reputation_checked_at: None,
            reputation_bad_lookups: 0,
        }
    }
}

/// A replacement requested from the provider for one proxy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyReplacement {
    /// When Kage asked. Replacements are counted against the monthly budget
    /// by this time.
    pub requested_at: Timestamp,
    /// Why.
    pub reason: ReplaceReason,
    /// The provider's handle for the request, once it accepted it.
    pub ticket: Option<String>,
}

/// One static residential IP with credentials.
#[derive(Debug, Clone, PartialEq)]
pub struct Proxy {
    /// Identity.
    pub id: ProxyId,
    /// Which provider owns the record.
    pub provider: ProxyProviderKind,
    /// The provider's own id for the proxy.
    pub provider_ref: String,
    /// Proxy host name or address.
    pub host: String,
    /// Proxy port.
    pub port: u16,
    /// Proxy user name, encrypted at rest (spec §19).
    pub username: SealedSecret,
    /// Proxy password, encrypted at rest (spec §19).
    pub password: SealedSecret,
    /// Proxy protocol.
    pub scheme: ProxyScheme,
    /// Country of the exit address as the provider states it: a fallback
    /// for Webshare's, a declaration for a provider that declares
    /// ([`ProxyProviderKind::declares_identity`]).
    pub country: Option<CountryCode>,
    /// The locale its persona speaks, as declared (BCP 47); `None` for the
    /// country's primary language, and for a provider that does not
    /// declare.
    pub locale: Option<String>,
    /// The IANA time zone of its persona, as declared.
    pub timezone: Option<String>,
    /// City of the exit address as the provider states it; informational.
    pub city: Option<String>,
    /// Autonomous system of the exit address, from the geo lookup when one
    /// succeeded, else from the provider.
    pub asn: Option<String>,
    /// Pool state.
    pub state: ProxyState,
    /// Failed health checks in a row.
    pub consecutive_failures: u32,
    /// Backoff cycles in a row without a passing check in between.
    pub backoff_count: u32,
    /// End of the current backoff, when in [`ProxyState::Backoff`].
    pub backoff_until: Option<Timestamp>,
    /// When the current run of failed checks began.
    pub failing_since: Option<Timestamp>,
    /// The replacement requested for this proxy, if any.
    pub replacement: Option<ProxyReplacement>,
    /// What the health checks last found.
    pub last_health: Option<ProxyHealth>,
    /// When the record was created.
    pub created_at: Timestamp,
    /// When the proxy was retired.
    pub retired_at: Option<Timestamp>,
}

impl Proxy {
    /// The observed geo record, when a lookup has succeeded.
    pub fn observed_geo(&self) -> Option<&GeoRecord> {
        self.last_health.as_ref()?.geo.as_ref()
    }

    /// The country to use for persona generation and policy `countries`
    /// filters: the declared one (ADR 0013); else the observed one, falling
    /// back to the provider's only when no geo lookup has succeeded yet.
    pub fn effective_country(&self) -> Option<CountryCode> {
        if let Some(declaration) = self.declaration() {
            return Some(declaration.country);
        }
        self.observed_geo().map(|geo| geo.country).or(self.country)
    }

    /// What the operator declared about the proxy's exit: `Some` when its
    /// provider declares ([`ProxyProviderKind::declares_identity`]) and a
    /// country is declared. Its persona is made from this, and a geo lookup
    /// only verifies it.
    pub fn declaration(&self) -> Option<Declaration> {
        if !self.provider.declares_identity() {
            return None;
        }
        Some(Declaration {
            country: self.country?,
            locale: self.locale.clone(),
            timezone: self.timezone.clone(),
        })
    }

    /// A declared entry without a country: it never carries a persona.
    /// The host's own rows are not: without a declared country they take
    /// the host's observed place (spec §25).
    pub fn undeclared(&self) -> bool {
        self.provider.declares_identity()
            && self.provider != ProxyProviderKind::Host
            && self.country.is_none()
    }

    /// Whether the last probe saw this proxy leave by another live proxy's
    /// exit address ([`ProxyHealth::exit_shared_with`]).
    pub fn exit_shared(&self) -> bool {
        self.last_health
            .as_ref()
            .is_some_and(|health| health.exit_shared_with.is_some())
    }

    /// Whether the proxy carries a persona: not a declared entry without a
    /// country, and not one whose exit address is another proxy's.
    pub fn carries_persona(&self) -> bool {
        !self.undeclared() && !self.exit_shared()
    }

    /// Whether a probe through the proxy has ever answered: the exit address
    /// an echo saw stays in the health record when a later probe fails. The
    /// host's own rows are never probed through and count as answered: they
    /// are the host's connection (spec §25).
    pub fn has_answered(&self) -> bool {
        self.provider == ProxyProviderKind::Host
            || self
                .last_health
                .as_ref()
                .is_some_and(|health| health.exit_ip.is_some())
    }

    /// Whether the proxy is one of the pool's plain exits only: a declared
    /// entry without a country, which carries no persona and so never
    /// reads any site as a person; level 0 prefers it (ADR 0013, spec §25).
    /// One whose exit address is another proxy's carries nothing at all.
    pub fn is_plain_exit(&self) -> bool {
        self.undeclared() && !self.exit_shared()
    }

    /// Whether the last probe saw the host's own address leave through this
    /// proxy. One such proxy makes the whole pool unsafe to use (see the
    /// pool's `egress_unsafe` flag).
    pub fn leak_detected(&self) -> bool {
        self.last_health
            .as_ref()
            .is_some_and(|health| health.leak_detected == Some(true))
    }
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;

    use super::{
        Declaration, GeoRecord, HealthFailure, Proxy, ProxyHealth, ProxyProviderKind, ProxyScheme,
        ProxyState, ReplaceReason,
    };
    use crate::config::EgressMode;
    use crate::ids::ProxyId;
    use crate::macros::test_support::assert_string_enum;
    use crate::secret::SealedSecret;

    fn geo(country: &str) -> GeoRecord {
        GeoRecord {
            country: country.parse().unwrap(),
            city: Some("Vienna".to_owned()),
            region: None,
            asn: Some("AS8447".to_owned()),
            org: Some("A1 Telekom Austria AG".to_owned()),
            timezone: Some("Europe/Vienna".to_owned()),
            loc: Some("48.2085,16.3721".to_owned()),
            ip: "203.0.113.9".parse().unwrap(),
            checked_at: Timestamp::now(),
        }
    }

    fn proxy() -> Proxy {
        Proxy {
            id: ProxyId::new(),
            provider: ProxyProviderKind::Webshare,
            provider_ref: "d-1".to_owned(),
            host: "198.51.100.10".to_owned(),
            port: 8080,
            username: SealedSecret::new(vec![1]),
            password: SealedSecret::new(vec![2]),
            scheme: ProxyScheme::Http,
            country: Some("DE".parse().unwrap()),
            locale: None,
            timezone: None,
            city: None,
            asn: None,
            state: ProxyState::New,
            consecutive_failures: 0,
            backoff_count: 0,
            backoff_until: None,
            failing_since: None,
            replacement: None,
            last_health: None,
            created_at: Timestamp::now(),
            retired_at: None,
        }
    }

    #[test]
    fn enum_names_are_the_spec_names() {
        assert_string_enum(
            ProxyProviderKind::ALL,
            ProxyProviderKind::as_str,
            &["webshare", "static", "list_url", "host"],
        );
        assert_string_enum(ProxyScheme::ALL, ProxyScheme::as_str, &["http"]);
        assert_string_enum(
            ProxyState::ALL,
            ProxyState::as_str,
            &[
                "new",
                "healthy",
                "degraded",
                "backoff",
                "replacing",
                "retired",
            ],
        );
        assert_string_enum(
            HealthFailure::ALL,
            HealthFailure::as_str,
            &["unreachable", "proxy_auth", "leak"],
        );
        assert_string_enum(
            ReplaceReason::ALL,
            ReplaceReason::as_str,
            &["unreachable", "reputation", "operator"],
        );
    }

    /// F648: the pool's rows under `proxies`, the host's own under `direct`.
    #[test]
    fn a_mode_serves_its_own_rows_only() {
        for provider in ProxyProviderKind::ALL {
            let row = Proxy {
                provider: *provider,
                ..proxy()
            };
            let host = *provider == ProxyProviderKind::Host;
            assert_eq!(EgressMode::Direct.serves(&row), host, "{provider:?}");
            assert_eq!(EgressMode::Proxies.serves(&row), !host, "{provider:?}");
        }
    }

    #[test]
    fn only_healthy_and_degraded_proxies_are_usable() {
        let usable: Vec<ProxyState> = ProxyState::ALL
            .iter()
            .copied()
            .filter(|state| state.is_usable())
            .collect();

        assert_eq!(usable, [ProxyState::Healthy, ProxyState::Degraded]);
    }

    #[test]
    fn every_state_but_retired_is_live() {
        let gone: Vec<ProxyState> = ProxyState::ALL
            .iter()
            .copied()
            .filter(|state| !state.is_live())
            .collect();

        assert_eq!(gone, [ProxyState::Retired]);
    }

    #[test]
    fn health_json_tolerates_missing_optional_fields() {
        let health: ProxyHealth =
            serde_json::from_str(r#"{"checked_at":"2026-10-08T12:00:00Z","reachable":true}"#)
                .unwrap();

        assert_eq!(health, ProxyHealth::new(health.checked_at, true));

        let full = ProxyHealth {
            failure: Some(HealthFailure::Leak),
            latency_ms: Some(120),
            exit_ip: Some("203.0.113.9".parse().unwrap()),
            exit_country: Some("AT".parse().unwrap()),
            country_match: Some(false),
            leak_detected: Some(false),
            geo: Some(geo("AT")),
            geo_mismatches: 2,
            reputation_score: Some(3),
            usage_type: Some("Fixed Line ISP".to_owned()),
            reputation_checked_at: Some(Timestamp::now()),
            reputation_bad_lookups: 1,
            ..ProxyHealth::new(Timestamp::now(), true)
        };
        let json = serde_json::to_string(&full).unwrap();
        assert_eq!(serde_json::from_str::<ProxyHealth>(&json).unwrap(), full);
    }

    #[test]
    fn a_proxy_has_answered_once_an_echo_saw_its_exit_and_the_host_always_has() {
        let mut proxy = proxy();
        assert!(!proxy.has_answered());
        // Failed probes and a reputation lookup leave no exit address.
        proxy.last_health = Some(ProxyHealth::new(Timestamp::now(), false));
        assert!(!proxy.has_answered());

        proxy.last_health = Some(ProxyHealth {
            exit_ip: Some("203.0.113.9".parse().unwrap()),
            ..ProxyHealth::new(Timestamp::now(), false)
        });
        assert!(proxy.has_answered());

        let mut host = self::proxy();
        host.provider = ProxyProviderKind::Host;
        assert!(host.has_answered());
        host.provider = ProxyProviderKind::Static;
        assert!(!host.has_answered());
    }

    #[test]
    fn the_observed_country_wins_over_the_providers() {
        let mut proxy = proxy();
        assert_eq!(proxy.effective_country().unwrap().as_str(), "DE");
        assert!(proxy.observed_geo().is_none());

        // A probe without a geo lookup changes nothing.
        proxy.last_health = Some(ProxyHealth::new(Timestamp::now(), true));
        assert_eq!(proxy.effective_country().unwrap().as_str(), "DE");

        proxy.last_health = Some(ProxyHealth {
            geo: Some(geo("AT")),
            ..ProxyHealth::new(Timestamp::now(), true)
        });
        assert_eq!(proxy.effective_country().unwrap().as_str(), "AT");
        assert_eq!(
            proxy.observed_geo().unwrap().timezone.as_deref(),
            Some("Europe/Vienna")
        );

        proxy.country = None;
        proxy.last_health = None;
        assert_eq!(proxy.effective_country(), None);
    }

    /// ADR 0013: the operator's list and the host's rows declare, and the
    /// declaration wins over the lookup; Webshare's country stays a
    /// fallback.
    #[test]
    fn a_declared_country_wins_and_an_entry_without_one_is_a_plain_exit() {
        assert!(ProxyProviderKind::Static.declares_identity());
        assert!(ProxyProviderKind::ListUrl.declares_identity());
        assert!(ProxyProviderKind::Host.declares_identity());
        assert!(!ProxyProviderKind::Webshare.declares_identity());

        let mut webshare = proxy();
        webshare.last_health = Some(ProxyHealth {
            geo: Some(geo("AT")),
            ..ProxyHealth::new(Timestamp::now(), true)
        });
        assert_eq!(webshare.declaration(), None);
        assert_eq!(webshare.effective_country().unwrap().as_str(), "AT");
        assert!(webshare.carries_persona());
        assert!(!webshare.is_plain_exit());

        let mut listed = webshare.clone();
        listed.provider = ProxyProviderKind::Static;
        listed.locale = Some("de-DE".to_owned());
        listed.timezone = Some("Europe/Berlin".to_owned());
        assert_eq!(
            listed.declaration(),
            Some(Declaration {
                country: "DE".parse().unwrap(),
                locale: Some("de-DE".to_owned()),
                timezone: Some("Europe/Berlin".to_owned()),
            })
        );
        // The lookup says Austria; the declaration says Germany, and wins.
        assert_eq!(listed.effective_country().unwrap().as_str(), "DE");
        assert!(listed.carries_persona());
        assert!(!listed.is_plain_exit());

        // Without a country: no persona, a plain exit.
        listed.country = None;
        assert_eq!(listed.declaration(), None);
        assert!(!listed.carries_persona());
        assert!(listed.is_plain_exit());
        assert_eq!(listed.effective_country().unwrap().as_str(), "AT");

        // The host's row without a declared country takes its observed
        // place, as in M14: it carries a persona and is no plain exit.
        let mut host = listed.clone();
        host.provider = ProxyProviderKind::Host;
        assert!(host.carries_persona());
        assert!(!host.is_plain_exit());
        host.country = Some("AT".parse().unwrap());
        assert_eq!(host.declaration().unwrap().country.as_str(), "AT");
    }

    #[test]
    fn a_proxy_that_shares_another_ones_exit_carries_nothing() {
        let mut shared = proxy();
        assert!(!shared.exit_shared());
        shared.last_health = Some(ProxyHealth {
            exit_shared_with: Some(ProxyId::new()),
            ..ProxyHealth::new(Timestamp::now(), true)
        });
        assert!(shared.exit_shared());
        assert!(!shared.carries_persona());
        assert!(!shared.is_plain_exit());
        shared.provider = ProxyProviderKind::Static;
        shared.country = None;
        assert!(!shared.carries_persona());
        assert!(!shared.is_plain_exit());
    }

    #[test]
    fn a_leak_is_read_from_the_last_probe() {
        let mut proxy = proxy();
        assert!(!proxy.leak_detected());

        for (flag, expected) in [(None, false), (Some(false), false), (Some(true), true)] {
            proxy.last_health = Some(ProxyHealth {
                leak_detected: flag,
                ..ProxyHealth::new(Timestamp::now(), true)
            });
            assert_eq!(proxy.leak_detected(), expected, "{flag:?}");
        }
    }

    #[test]
    fn geo_records_compare_by_place_not_by_time() {
        let first = geo("AT");
        let mut later = first.clone();
        later.checked_at += jiff::SignedDuration::from_hours(24);
        assert!(first.same_location(&later));

        let mut moved = first.clone();
        moved.timezone = Some("Europe/Berlin".to_owned());
        assert!(!first.same_location(&moved));
        assert!(!first.same_location(&geo("DE")));

        // The centre of a city drifting in the lookup's data is no move.
        let mut drifted = first.clone();
        drifted.loc = Some("48.2100,16.3700".to_owned());
        assert!(first.same_location(&drifted));
    }

    #[test]
    fn coordinates_are_read_from_the_lookups_pair() {
        let mut record = geo("AT");
        assert_eq!(record.coordinates(), Some((48.2085, 16.3721)));

        for (loc, expected) in [
            (Some(" -33.8688 , 151.2093 "), Some((-33.8688, 151.2093))),
            (Some("90,-180"), Some((90.0, -180.0))),
            (Some("91,10"), None),
            (Some("10,181"), None),
            (Some("48.2085"), None),
            (Some("north,east"), None),
            (Some(""), None),
            (None, None),
        ] {
            record.loc = loc.map(str::to_owned);
            assert_eq!(record.coordinates(), expected, "{loc:?}");
        }

        // A record stored before the field existed reads as having none.
        let old: GeoRecord = serde_json::from_str(
            r#"{"country":"AT","ip":"203.0.113.9","checked_at":"2026-10-08T12:00:00Z"}"#,
        )
        .unwrap();
        assert_eq!(old.loc, None);
    }
}
