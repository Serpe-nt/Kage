//! Configuration of the proxy pool (spec §7): the provider, the Webshare
//! API client, the pool state machine, the health checks and the reputation
//! lookups.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::domain::CountryCode;
use crate::duration::HumanDuration;
use crate::macros::string_enum;
use crate::secret::Secret;

/// Webshare's documented limit for its general API, requests per minute.
pub const WEBSHARE_GENERAL_LIMIT_PER_MINUTE: u32 = 240;

/// Webshare's documented limit for the proxy list endpoints, requests per
/// minute.
pub const WEBSHARE_LIST_LIMIT_PER_MINUTE: u32 = 60;

/// The Webshare account and its API client (spec §7.2).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebshareConfig {
    /// API token. Secret: `KAGE__WEBSHARE__API_KEY`.
    #[serde(default)]
    pub api_key: Option<Secret>,
    /// Root of the API. The versioned paths (`v2/…`, `v3/…`) are appended.
    #[serde(default = "default_webshare_base_url")]
    pub base_url: String,
    /// The plan to manage. `null` uses the plan of the active subscription.
    #[serde(default)]
    pub plan_id: Option<u64>,
    /// Proxies per page of the list endpoints.
    #[serde(default = "default_page_size")]
    pub page_size: u32,
    /// Kage's own ceiling for the general API. Webshare allows 240.
    #[serde(default = "default_requests_per_minute")]
    pub requests_per_minute: u32,
    /// Kage's own ceiling for the proxy list endpoints. Webshare allows 60.
    #[serde(default = "default_list_requests_per_minute")]
    pub list_requests_per_minute: u32,
    /// Timeout of one API request.
    #[serde(default = "default_api_timeout")]
    pub timeout: HumanDuration,
    /// How long to stay away after a 429 that names no `Retry-After`.
    #[serde(default = "default_rate_limit_backoff")]
    pub rate_limit_backoff: HumanDuration,
    /// Extra tries after a 429 or a failed read. A request that changes
    /// something is never sent twice.
    #[serde(default = "default_api_retries")]
    pub max_retries: u32,
    /// The account's automatic replacement settings the operator leaves on
    /// on purpose (decision D31). One of them being on is recorded as an
    /// informational event instead of the alert
    /// `provider_auto_replace_enabled`, and a proxy Webshare replaced for
    /// that reason is retired without the alert `provider_replaced_proxy`:
    /// its persona is retired and a new one generated either way. Names
    /// are Webshare's own, see [`WEBSHARE_AUTO_REPLACE_SETTINGS`].
    #[serde(default = "default_accepted_auto_replace")]
    pub accepted_auto_replace: Vec<String>,
}

/// The four settings of a Webshare account that replace proxies without
/// being asked.
pub const WEBSHARE_AUTO_REPLACE_SETTINGS: [&str; 4] = [
    "auto_replace_invalid_proxies",
    "auto_replace_low_country_confidence_proxies",
    "auto_replace_out_of_rotation_proxies",
    "auto_replace_failed_site_check_proxies",
];

fn default_accepted_auto_replace() -> Vec<String> {
    // Webshare replaces only a proxy its own checks find dead, which Kage
    // would have replaced anyway after its backoff.
    vec!["auto_replace_invalid_proxies".to_owned()]
}

fn default_webshare_base_url() -> String {
    "https://proxy.webshare.io/api/".to_owned()
}

const fn default_page_size() -> u32 {
    100
}

const fn default_requests_per_minute() -> u32 {
    120
}

const fn default_list_requests_per_minute() -> u32 {
    30
}

const fn default_api_timeout() -> HumanDuration {
    HumanDuration::from_secs(30)
}

const fn default_rate_limit_backoff() -> HumanDuration {
    HumanDuration::from_secs(60)
}

const fn default_api_retries() -> u32 {
    2
}

impl Default for WebshareConfig {
    fn default() -> Self {
        Self {
            api_key: None,
            base_url: default_webshare_base_url(),
            plan_id: None,
            page_size: default_page_size(),
            requests_per_minute: default_requests_per_minute(),
            list_requests_per_minute: default_list_requests_per_minute(),
            timeout: default_api_timeout(),
            rate_limit_backoff: default_rate_limit_backoff(),
            max_retries: default_api_retries(),
            accepted_auto_replace: default_accepted_auto_replace(),
        }
    }
}

/// IP reputation lookups (spec §7.4).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReputationConfig {
    /// AbuseIPDB key; lookups are disabled without it. Secret:
    /// `KAGE__REPUTATION__ABUSEIPDB_KEY`.
    #[serde(default)]
    pub abuseipdb_key: Option<Secret>,
    /// Root of the AbuseIPDB API.
    #[serde(default = "default_abuseipdb_base_url")]
    pub base_url: String,
    /// How often each proxy's address is looked up.
    #[serde(default = "default_reputation_interval")]
    pub interval: HumanDuration,
    /// Abuse confidence score, 0 to 100, at or above which an address is bad.
    #[serde(default = "default_bad_score")]
    pub bad_score: u8,
    /// Lookups in a row that must say bad before the proxy is replaced.
    #[serde(default = "default_bad_lookups")]
    pub bad_lookups: u32,
    /// How far back reports count, in days.
    #[serde(default = "default_max_age_days")]
    pub max_age_days: u16,
}

fn default_abuseipdb_base_url() -> String {
    "https://api.abuseipdb.com/api/v2/".to_owned()
}

const fn default_reputation_interval() -> HumanDuration {
    HumanDuration::from_hours(24)
}

const fn default_bad_score() -> u8 {
    75
}

const fn default_bad_lookups() -> u32 {
    2
}

const fn default_max_age_days() -> u16 {
    90
}

impl Default for ReputationConfig {
    fn default() -> Self {
        Self {
            abuseipdb_key: None,
            base_url: default_abuseipdb_base_url(),
            interval: default_reputation_interval(),
            bad_score: default_bad_score(),
            bad_lookups: default_bad_lookups(),
            max_age_days: default_max_age_days(),
        }
    }
}

string_enum! {
    /// Where the proxy list comes from.
    pub enum ProviderChoice {
        /// Webshare when its API key is set, else the static list when one
        /// is set, else the lists served at a URL when sources are, else no
        /// provider.
        Auto => "auto",
        /// The Webshare API. Needs `KAGE__WEBSHARE__API_KEY`.
        Webshare => "webshare",
        /// The static list. Needs `KAGE__PROXIES__STATIC_LIST`.
        Static => "static",
        /// Lists served at a URL. Needs `KAGE__LIST_URL__SOURCES`.
        ListUrl => "list_url",
        /// No provider: the pool stays empty and every fetch fails, because
        /// Kage never connects to a target directly.
        None => "none",
    }
}

string_enum! {
    /// The provider the configuration resolves to.
    pub enum ResolvedProvider {
        /// The Webshare API.
        Webshare => "webshare",
        /// The static list.
        Static => "static",
        /// Lists served at a URL.
        ListUrl => "list_url",
        /// No provider.
        None => "none",
    }
}

/// The health checks of the pool (spec §7.4).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProxyHealthConfig {
    /// Time between two probes of one proxy, before jitter.
    #[serde(default = "default_health_interval")]
    pub interval: HumanDuration,
    /// Each wait is the interval times a factor drawn from
    /// `1 - jitter ..= 1 + jitter`, per proxy, so probes never run in step.
    #[serde(default = "default_health_jitter")]
    pub jitter: f64,
    /// Timeout of one probe request.
    #[serde(default = "default_health_timeout")]
    pub timeout: HumanDuration,
    /// Most probes in flight at once.
    #[serde(default = "default_health_concurrency")]
    pub max_concurrent: u32,
    /// The first probes after start are spread over this long.
    #[serde(default = "default_startup_spread")]
    pub startup_spread: HumanDuration,
    /// Echo read through every proxy for reachability, latency, the exit
    /// address and the leak check. Unset, the provider's own echo when it
    /// runs one (Webshare's, which sees every connection anyway), else the
    /// public echo `https://checkip.amazonaws.com/`, whose operator then sees
    /// every proxy address on the probe's schedule (ADR 0013). The
    /// operator's own echo (`kage echo serve`) is the private choice. It
    /// answers the address as text, or JSON with it under `ip`.
    #[serde(default)]
    pub echo_url: Option<String>,
    /// Second echo, tried once when the first fails before the failure
    /// counts. When it is the echo in force, the confirmation is a second
    /// read on a fresh tunnel. `null` disables the confirmation.
    #[serde(default = "default_confirm_url")]
    pub confirm_url: Option<String>,
    /// Geo lookup of the exit address: on the first check of a new proxy,
    /// when the exit address changes, and once per `geo_interval`. `null`
    /// disables the country check.
    #[serde(default = "default_geo_url")]
    pub geo_url: Option<String>,
    /// Time between two geo lookups of one proxy, before jitter.
    #[serde(default = "default_geo_interval")]
    pub geo_interval: HumanDuration,
    /// Lookups in a row that must disagree with the provider's country
    /// before the proxy is marked degraded.
    #[serde(default = "default_geo_mismatches")]
    pub geo_mismatches: u32,
    /// Echo read without a proxy to learn the host's own public address,
    /// which the leak check compares against. Unset, the provider's own echo
    /// when it runs one, else a public echo of another operator than the
    /// probe's (`https://api.ipify.org/`), so that nobody outside sees both
    /// the host and the pool; under `egress.mode: direct` always the
    /// latter (ADR 0013).
    #[serde(default)]
    pub host_ip_url: Option<String>,
    /// How often the host address is read again.
    #[serde(default = "default_host_ip_refresh")]
    pub host_ip_refresh: HumanDuration,
    /// wreq-util emulation profile of the probe client for a proxy without
    /// a persona, or with one the http path does not serve. The server and
    /// `kage proxy health` probe any other as its persona.
    #[serde(default = "default_probe_profile")]
    pub profile: String,
    /// Platform the probe client claims: windows, macos or linux.
    #[serde(default = "default_probe_platform")]
    pub platform: String,
}

const fn default_health_interval() -> HumanDuration {
    HumanDuration::from_mins(5)
}

const fn default_health_jitter() -> f64 {
    0.25
}

const fn default_health_timeout() -> HumanDuration {
    HumanDuration::from_secs(20)
}

const fn default_health_concurrency() -> u32 {
    3
}

const fn default_startup_spread() -> HumanDuration {
    HumanDuration::from_mins(2)
}

#[allow(clippy::unnecessary_wraps)]
fn default_confirm_url() -> Option<String> {
    Some("https://checkip.amazonaws.com/".to_owned())
}

#[allow(clippy::unnecessary_wraps)]
fn default_geo_url() -> Option<String> {
    Some("https://ipinfo.io/json".to_owned())
}

const fn default_geo_interval() -> HumanDuration {
    HumanDuration::from_hours(24)
}

const fn default_geo_mismatches() -> u32 {
    2
}

const fn default_host_ip_refresh() -> HumanDuration {
    HumanDuration::from_hours(1)
}

fn default_probe_profile() -> String {
    "chrome_149".to_owned()
}

fn default_probe_platform() -> String {
    "windows".to_owned()
}

impl Default for ProxyHealthConfig {
    fn default() -> Self {
        Self {
            interval: default_health_interval(),
            jitter: default_health_jitter(),
            timeout: default_health_timeout(),
            max_concurrent: default_health_concurrency(),
            startup_spread: default_startup_spread(),
            echo_url: None,
            confirm_url: default_confirm_url(),
            geo_url: default_geo_url(),
            geo_interval: default_geo_interval(),
            geo_mismatches: default_geo_mismatches(),
            host_ip_url: None,
            host_ip_refresh: default_host_ip_refresh(),
            profile: default_probe_profile(),
            platform: default_probe_platform(),
        }
    }
}

/// The proxy pool (spec §7.2, §7.3).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProxiesConfig {
    /// Where the proxy list comes from.
    #[serde(default = "default_provider")]
    pub provider: ProviderChoice,
    /// The operator's declared proxy list, for proxies of any vendor
    /// (ADR 0013). Secret: `KAGE__PROXIES__STATIC_LIST`, or a file named by
    /// `KAGE__PROXIES__STATIC_LIST_FILE`. See [`StaticProxy::parse_list`]
    /// for the two formats.
    #[serde(default)]
    pub static_list: Option<Secret>,
    /// The file the declared list was read from, when it came from one: it
    /// is read again at every sync, and a version that does not parse
    /// leaves the last good one in force. A file without an entry is a
    /// declared list too (F508). Set by the loader, never by the
    /// configuration file.
    #[serde(skip)]
    pub static_list_file: Option<std::path::PathBuf>,
    /// How often the pool is reconciled with the provider's list and the
    /// account is read.
    #[serde(default = "default_sync_interval")]
    pub sync_interval: HumanDuration,
    /// Syncs in a row a proxy must be missing from the provider's list
    /// before it is retired, unless the provider itself reports it replaced.
    #[serde(default = "default_missing_syncs")]
    pub missing_syncs: u32,
    /// Replacements Kage may request per budget window: the provider's
    /// subscription term when the account reports one, else the UTC
    /// calendar month.
    #[serde(default = "default_replacements_per_month")]
    pub replacements_per_month: u32,
    /// Failed checks in a row that send a proxy into backoff (N).
    #[serde(default = "default_failure_threshold")]
    pub failure_threshold: u32,
    /// First backoff; it doubles with every cycle in a row.
    #[serde(default = "default_backoff_base")]
    pub backoff_base: HumanDuration,
    /// Longest backoff.
    #[serde(default = "default_backoff_cap")]
    pub backoff_cap: HumanDuration,
    /// Backoff cycles in a row before a replacement is considered (M).
    #[serde(default = "default_backoff_cycles")]
    pub backoff_cycles: u32,
    /// How long a proxy must have been failing without a break before it is
    /// replaced. Both this and `backoff_cycles` must be reached.
    #[serde(default = "default_replace_after")]
    pub replace_after: HumanDuration,
    /// The health checks.
    #[serde(default)]
    pub health: ProxyHealthConfig,
}

const fn default_provider() -> ProviderChoice {
    ProviderChoice::Auto
}

const fn default_sync_interval() -> HumanDuration {
    HumanDuration::from_mins(10)
}

const fn default_missing_syncs() -> u32 {
    3
}

const fn default_replacements_per_month() -> u32 {
    5
}

const fn default_failure_threshold() -> u32 {
    3
}

const fn default_backoff_base() -> HumanDuration {
    HumanDuration::from_mins(1)
}

const fn default_backoff_cap() -> HumanDuration {
    HumanDuration::from_hours(1)
}

const fn default_backoff_cycles() -> u32 {
    3
}

const fn default_replace_after() -> HumanDuration {
    HumanDuration::from_hours(6)
}

impl Default for ProxiesConfig {
    fn default() -> Self {
        Self {
            provider: default_provider(),
            static_list: None,
            static_list_file: None,
            sync_interval: default_sync_interval(),
            missing_syncs: default_missing_syncs(),
            replacements_per_month: default_replacements_per_month(),
            failure_threshold: default_failure_threshold(),
            backoff_base: default_backoff_base(),
            backoff_cap: default_backoff_cap(),
            backoff_cycles: default_backoff_cycles(),
            replace_after: default_replace_after(),
            health: ProxyHealthConfig::default(),
        }
    }
}

/// One proxy of the declared list (ADR 0013).
///
/// The declared `country`, `locale` and `timezone` are the identity of
/// the proxy's persona; a geo lookup only verifies them. An entry without
/// a country gets no persona and serves as a plain exit (level 0) only.
#[derive(Debug, Clone)]
pub struct StaticProxy {
    /// A stable name for the proxy; `host:port` when the list gives none.
    pub id: String,
    /// Proxy host name or address.
    pub host: String,
    /// Proxy port.
    pub port: u16,
    /// Proxy user name; empty, as the password is, for a proxy that knows
    /// the host by its address and takes no login (F73).
    pub username: Secret,
    /// Proxy password.
    pub password: Secret,
    /// The country the operator declares the exit address in.
    pub country: Option<CountryCode>,
    /// The locale its persona speaks (BCP 47, the country as region); the
    /// country's primary language when unset.
    pub locale: Option<String>,
    /// The IANA time zone of its persona; the lookup's when it agrees on
    /// the country, else the country's main zone, when unset.
    pub timezone: Option<String>,
    /// City of the exit address, informational: shown, never compared.
    pub city: Option<String>,
    /// Autonomous system of the exit address, informational.
    pub asn: Option<String>,
}

/// The YAML form of a static list.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StaticListDocument {
    proxies: Vec<StaticProxyEntry>,
}

/// The YAML form of one static proxy: `url`, or host and port with the
/// login, when the proxy takes one.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StaticProxyEntry {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    host: Option<String>,
    #[serde(default)]
    port: Option<u16>,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    password: Option<String>,
    #[serde(default)]
    country: Option<CountryCode>,
    #[serde(default)]
    locale: Option<String>,
    #[serde(default)]
    timezone: Option<String>,
    #[serde(default)]
    city: Option<String>,
    #[serde(default)]
    asn: Option<String>,
}

/// Why a static proxy list was rejected. The message names the entry, never
/// its content: the list holds credentials.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("static proxy list: {0}")]
pub struct StaticListError(String);

impl StaticListError {
    /// The message without what kind of list it is about.
    pub(super) fn reason(&self) -> &str {
        &self.0
    }
}

/// What an entry declares besides where the proxy is and how to log in.
#[derive(Default)]
struct Declared {
    id: Option<String>,
    country: Option<CountryCode>,
    locale: Option<String>,
    timezone: Option<String>,
    city: Option<String>,
    asn: Option<String>,
}

impl StaticProxy {
    /// Parses a static proxy list in one of two formats.
    ///
    /// One proxy per line, the format of Webshare's own list download with
    /// Kage's two optional fields, a country and a locale. Blank lines and
    /// lines starting with `#` are skipped, and so is a byte order mark. A
    /// `#` behind a space is refused: it may begin a comment or be part of
    /// a password (F509):
    ///
    /// ```text
    /// 198.51.100.10:8080:username:password
    /// 198.51.100.11:8080:username:password:DE
    /// 198.51.100.12:8080:username:password:CH:fr-CH
    /// ```
    ///
    /// A proxy that knows the host by its address takes no login (F73):
    /// `host:port` alone, or, with a country, both fields left empty:
    ///
    /// ```text
    /// 198.51.100.13:8080
    /// 198.51.100.14:8080:::DE
    /// ```
    ///
    /// Or a YAML document with a `proxies` list, which also covers a
    /// password or a host that contains a colon, a time zone and a city,
    /// and a proxy written as a URL:
    ///
    /// ```yaml
    /// proxies:
    ///   - id: vienna-1
    ///     host: 198.51.100.10
    ///     port: 8080
    ///     username: user
    ///     password: "pa:ss"
    ///     country: AT
    ///     locale: de-AT
    ///     timezone: Europe/Vienna
    ///     city: Vienna
    ///   - url: http://user:pa%3Ass@198.51.100.11:8080
    ///     country: FR
    /// ```
    ///
    /// # Errors
    ///
    /// Fails on a malformed entry, a port of 0, an empty host, half a login
    /// (a user name without a password, or a password without a user name),
    /// a declaration no persona can be made from
    /// ([`crate::config::declared::check`]), two entries with the same id,
    /// or two entries with the same proxy and login (one address would
    /// carry two personas).
    pub fn parse_list(text: &str) -> Result<Vec<Self>, StaticListError> {
        // A byte order mark is no part of the first entry.
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let proxies = if is_yaml(text) {
            Self::parse_yaml(text)?
        } else {
            Self::parse_lines(text)?
        };
        for (index, proxy) in proxies.iter().enumerate() {
            let earlier = &proxies[..index];
            if earlier.iter().any(|other| other.id == proxy.id) {
                return Err(StaticListError(format!(
                    "entry {} repeats the id of an earlier entry (the id is host:port unless one \
                     is given: entries that share a host and port, as a gateway's sessions do, \
                     need an id each, in the YAML form)",
                    index + 1
                )));
            }
            if let Some(position) = earlier.iter().position(|other| other.same_exit(proxy)) {
                return Err(StaticListError(format!(
                    "entry {} repeats the proxy and login of entry {}: one address would carry \
                     two personas",
                    index + 1,
                    position + 1
                )));
            }
        }
        Ok(proxies)
    }

    /// Whether two entries name the same proxy with the same login.
    fn same_exit(&self, other: &Self) -> bool {
        self.host.eq_ignore_ascii_case(&other.host)
            && self.port == other.port
            && self.username.expose() == other.username.expose()
            && self.password.expose() == other.password.expose()
    }

    fn parse_yaml(text: &str) -> Result<Vec<Self>, StaticListError> {
        let read = crate::yaml::entries_from_str(text, "proxies");
        let document: StaticListDocument = read.map_err(|why| {
            StaticListError(format!(
                "{why}; the YAML form must be `proxies:` with a list of entries that have url, \
                 or host and port with username and password (neither for a proxy that knows \
                 this host by its address), and optionally id, country, locale, timezone, city \
                 and asn; a password or a name that YAML reads as a number (`0123`, `12345`) is \
                 written in quotes"
            ))
        })?;
        document
            .proxies
            .into_iter()
            .enumerate()
            .map(|(index, entry)| Self::from_entry(index + 1, entry))
            .collect()
    }

    fn from_entry(position: usize, entry: StaticProxyEntry) -> Result<Self, StaticListError> {
        let problem = |what: &str| StaticListError(format!("entry {position}: {what}"));
        let declared = Declared {
            id: entry.id,
            country: entry.country,
            locale: entry.locale,
            timezone: entry.timezone,
            city: entry.city,
            asn: entry.asn,
        };
        let fields = (entry.host, entry.port, entry.username, entry.password);
        match (entry.url, fields) {
            (Some(url), (None, None, None, None)) => {
                let (host, port, login) = parse_url(&url).map_err(problem)?;
                Self::checked(position, &host, port, login, declared)
            }
            (Some(_), _) => Err(problem(
                "give either url, or host, port, username and password, not both",
            )),
            (None, (Some(host), Some(port), Some(username), Some(password))) => {
                Self::checked(position, &host, port, Some((username, password)), declared)
            }
            (None, (Some(host), Some(port), None, None)) => {
                Self::checked(position, &host, port, None, declared)
            }
            (None, (Some(_), Some(_), _, _)) => Err(problem(HALF_A_LOGIN)),
            (None, _) => Err(problem("host and port are both needed, or a url")),
        }
    }

    /// The line form of [`StaticProxy::parse_list`], without its look at
    /// repeated entries.
    pub(super) fn parse_lines(text: &str) -> Result<Vec<Self>, StaticListError> {
        let mut proxies = Vec::new();
        for (index, line) in text.lines().enumerate() {
            let number = index + 1;
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            // Read as a comment it could cut a password short, read as the
            // password it could be a comment: the operator says which.
            if line.contains(" #") || line.contains("\t#") {
                return Err(StaticListError(format!(
                    "line {number}: there is a # behind a space: a comment has a line of its own, \
                     and a password with a space and a # in it is written in the YAML form, in \
                     quotes"
                )));
            }
            let fields: Vec<&str> = line.split(':').collect();
            let (host, port, username, password, country, locale) = match fields.as_slice() {
                [host, port] => (*host, *port, "", "", None, None),
                [_, _, _] => {
                    return Err(StaticListError(format!(
                        "line {number}: {HALF_A_LOGIN}; a country without a login is written \
                         host:port:::country"
                    )));
                }
                [host, port, username, password] => {
                    (*host, *port, *username, *password, None, None)
                }
                [host, port, username, password, country] => {
                    (*host, *port, *username, *password, Some(*country), None)
                }
                [host, port, username, password, country, locale] => (
                    *host,
                    *port,
                    *username,
                    *password,
                    Some(*country),
                    Some(*locale),
                ),
                _ => {
                    return Err(StaticListError(format!(
                        "line {number}: expected host:port:username:password[:country[:locale]], \
                         or host:port[:::country[:locale]] for a proxy that takes no login"
                    )));
                }
            };
            let port: u16 = port
                .parse()
                .map_err(|_| StaticListError(format!("line {number}: the port is not a number")))?;
            let country = country
                .map(|code| {
                    CountryCode::new(code).map_err(|_| {
                        StaticListError(format!(
                            "line {number}: the country is not a two-letter code"
                        ))
                    })
                })
                .transpose()?;
            proxies.push(Self::checked(
                number,
                host,
                port,
                // Both left empty: the proxy takes no login.
                (!username.is_empty() || !password.is_empty())
                    .then(|| (username.to_owned(), password.to_owned())),
                Declared {
                    country,
                    locale: locale.map(str::to_owned),
                    ..Declared::default()
                },
            )?);
        }
        Ok(proxies)
    }

    fn checked(
        position: usize,
        host: &str,
        port: u16,
        login: Option<Login>,
        declared: Declared,
    ) -> Result<Self, StaticListError> {
        let problem = |what: &str| StaticListError(format!("entry {position}: {what}"));
        let host = host.trim();
        // An IPv6 address as a URL writes it, in brackets, which it is
        // connected to without.
        let host = host
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
            .filter(|inner| inner.parse::<std::net::Ipv6Addr>().is_ok())
            .unwrap_or(host)
            .to_owned();
        if host.is_empty() || host.contains(char::is_whitespace) || host.contains('/') {
            return Err(problem("the host is empty or not a host name"));
        }
        // The host is shown and logged; what stands before an `@` is a
        // credential.
        if host.contains('@') {
            return Err(problem(
                "the host has an @ in it: a login in front of the host is written as a url \
                 (http://user:pass@host:port) in the YAML form",
            ));
        }
        if port == 0 {
            return Err(problem("the port must not be 0"));
        }
        if login.as_ref().is_some_and(|(name, _)| name.is_empty()) {
            return Err(problem("the user name is empty"));
        }
        if login
            .as_ref()
            .is_some_and(|(_, password)| password.is_empty())
        {
            return Err(problem(HALF_A_LOGIN));
        }
        let (username, password) = login.unwrap_or_default();
        let id = match declared.id {
            Some(id) if id.trim().is_empty() => return Err(problem("the id is empty")),
            Some(id) => id.trim().to_owned(),
            None => format!("{host}:{port}"),
        };
        let filled = |value: Option<String>| value.filter(|value| !value.trim().is_empty());
        let locale = filled(declared.locale);
        let timezone = filled(declared.timezone);
        // The rule of every declaration; its message names the field only.
        crate::config::declared::check(
            declared.country,
            locale.as_deref(),
            timezone.as_deref(),
            &|field| format!("entry {position}: {field}"),
        )
        .map_err(StaticListError)?;
        Ok(Self {
            id,
            host,
            port,
            username: Secret::new(username),
            password: Secret::new(password),
            country: declared.country,
            // The tag as the tables write it: language lower, region upper.
            locale: locale.map(|tag| normalize_locale(&tag)),
            timezone,
            city: filled(declared.city),
            asn: filled(declared.asn),
        })
    }
}

/// Whether a declared list is in the YAML form: its first line that is
/// neither blank nor a comment is `proxies:`, or the `---` that may begin a
/// document. `proxies:3128` is an entry, a proxy of that name.
fn is_yaml(text: &str) -> bool {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
        .is_some_and(|line| {
            ["proxies:", "---"].iter().any(|start| {
                line.strip_prefix(start)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
            })
        })
}

/// The user name and the password of an entry.
type Login = (String, String);

/// What an entry with one half of a login is told (F73).
const HALF_A_LOGIN: &str = "a user name and a password go together: give both, or neither for a \
                            proxy that knows this host by its address";

/// A `language-REGION` tag as the tables write it: `de-AT`.
pub(super) fn normalize_locale(tag: &str) -> String {
    match tag.split_once('-') {
        Some((language, region)) => format!(
            "{}-{}",
            language.to_ascii_lowercase(),
            region.to_ascii_uppercase()
        ),
        None => tag.to_owned(),
    }
}

/// The host, the port and the login of a proxy written as a URL:
/// `http://user:password@host:port`, the login percent-decoded, or
/// `http://host:port` for a proxy that takes none. The message never quotes
/// the URL: it may hold the password.
fn parse_url(text: &str) -> Result<(String, u16, Option<Login>), &'static str> {
    let url = url::Url::parse(text.trim()).map_err(|_| "the url is not a URL")?;
    match url.scheme() {
        "http" => {}
        "socks5" | "socks5h" | "socks4" | "socks" => {
            return Err("a SOCKS proxy is not supported; the url's scheme must be http");
        }
        _ => return Err("the url's scheme must be http"),
    }
    if !matches!(url.path(), "" | "/") || url.query().is_some() || url.fragment().is_some() {
        return Err("the url has a path, a query or a fragment; it names a proxy only");
    }
    let host = url
        .host_str()
        .ok_or("the url has no host")?
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_owned();
    let port = url
        .port()
        .or_else(|| names_port_80(text).then_some(80))
        .ok_or("the url names no port")?;
    if url.username().is_empty() && url.password().is_none() {
        return Ok((host, port, None));
    }
    let username = percent_decode(url.username()).ok_or("the url's user name is not text")?;
    let password = percent_decode(url.password().unwrap_or_default())
        .ok_or("the url's password is not text")?;
    if username.is_empty() || url.password().is_none() {
        return Err(HALF_A_LOGIN);
    }
    Ok((host, port, Some((username, password))))
}

/// Whether an `http` URL says `:80`. A parsed one does not tell: 80 is the
/// scheme's own port, which the parser drops (F341).
fn names_port_80(text: &str) -> bool {
    text.split_once("://")
        .and_then(|(_, rest)| rest.split(['/', '\\', '?', '#']).next())
        .map(|authority| authority.rsplit_once('@').map_or(authority, |(_, at)| at))
        .and_then(|host_and_port| host_and_port.rsplit_once(':'))
        .is_some_and(|(_, port)| port.trim_end().parse() == Ok(80_u16))
}

/// `%XX` sequences of a URL's user name or password as the bytes they
/// stand for, read as UTF-8; `None` for a broken escape or bytes that are
/// no text.
fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        if byte == b'%' {
            let hex = std::str::from_utf8(bytes.get(index + 1..index + 3)?)
                .ok()
                .filter(|hex| hex.bytes().all(|byte| byte.is_ascii_hexdigit()))?;
            decoded.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            decoded.push(byte);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

/// Checks `webshare.accepted_auto_replace`: each name is one of the
/// provider's four settings, and none is named twice.
fn accepted_settings(accepted: &[String]) -> Result<(), String> {
    for (index, name) in accepted.iter().enumerate() {
        if !WEBSHARE_AUTO_REPLACE_SETTINGS.contains(&name.as_str()) {
            return Err(format!(
                "webshare.accepted_auto_replace[{index}] is not one of {}",
                WEBSHARE_AUTO_REPLACE_SETTINGS.join(", ")
            ));
        }
        if accepted[..index].contains(name) {
            return Err(format!(
                "webshare.accepted_auto_replace names {name} more than once"
            ));
        }
    }
    Ok(())
}

/// Checks the pool sections; returns the first problem as a message.
pub(super) fn validate(
    webshare: &WebshareConfig,
    reputation: &ReputationConfig,
    proxies: &ProxiesConfig,
) -> Result<(), String> {
    let fail = |message: &str| Err(message.to_owned());
    let second = Duration::from_secs(1);

    http_url("webshare.base_url", &webshare.base_url, true)?;
    keyed_url("webshare.base_url", &webshare.base_url)?;
    if !(1..=100).contains(&webshare.page_size) {
        return fail("webshare.page_size must be between 1 and 100");
    }
    if !(1..WEBSHARE_GENERAL_LIMIT_PER_MINUTE).contains(&webshare.requests_per_minute) {
        return fail(
            "webshare.requests_per_minute must be between 1 and 239, below Webshare's limit of 240",
        );
    }
    if !(1..WEBSHARE_LIST_LIMIT_PER_MINUTE).contains(&webshare.list_requests_per_minute) {
        return fail(
            "webshare.list_requests_per_minute must be between 1 and 59, below Webshare's limit of 60",
        );
    }
    if webshare.timeout.get() < second {
        return fail("webshare.timeout must be at least 1s");
    }
    if webshare.max_retries > 10 {
        return fail("webshare.max_retries must be at most 10");
    }
    accepted_settings(&webshare.accepted_auto_replace)?;

    http_url("reputation.base_url", &reputation.base_url, true)?;
    keyed_url("reputation.base_url", &reputation.base_url)?;
    if reputation.interval.get() < Duration::from_hours(1) {
        return fail("reputation.interval must be at least 1h");
    }
    if !(1..=100).contains(&reputation.bad_score) {
        return fail("reputation.bad_score must be between 1 and 100");
    }
    if reputation.bad_lookups == 0 {
        return fail("reputation.bad_lookups must be at least 1");
    }
    if !(1..=365).contains(&reputation.max_age_days) {
        return fail("reputation.max_age_days must be between 1 and 365");
    }

    if proxies.sync_interval.get() < second {
        return fail("proxies.sync_interval must be at least 1s");
    }
    if proxies.missing_syncs == 0 {
        return fail("proxies.missing_syncs must be at least 1");
    }
    if proxies.failure_threshold == 0 {
        return fail("proxies.failure_threshold must be at least 1");
    }
    if proxies.backoff_base.get() < second {
        return fail("proxies.backoff_base must be at least 1s");
    }
    if proxies.backoff_cap.get() < proxies.backoff_base.get() {
        return fail("proxies.backoff_cap must not be shorter than proxies.backoff_base");
    }
    if proxies.backoff_cycles == 0 {
        return fail("proxies.backoff_cycles must be at least 1");
    }

    let health = &proxies.health;
    // At most a day: a longer wait would overflow the date of the next
    // probe (F137), and a proxy nobody looks at for a day is not watched.
    if health.interval.get() < second || health.interval.get() > Duration::from_hours(24) {
        return fail("proxies.health.interval must be between 1s and 1d");
    }
    if !(0.0..=0.9).contains(&health.jitter) {
        return fail("proxies.health.jitter must be between 0 and 0.9");
    }
    if health.timeout.get() < second {
        return fail("proxies.health.timeout must be at least 1s");
    }
    if health.max_concurrent == 0 {
        return fail("proxies.health.max_concurrent must be at least 1");
    }
    if let Some(url) = &health.echo_url {
        http_url("proxies.health.echo_url", url, false)?;
    }
    if let Some(url) = &health.confirm_url {
        http_url("proxies.health.confirm_url", url, false)?;
    }
    if let Some(url) = &health.geo_url {
        http_url("proxies.health.geo_url", url, false)?;
    }
    if health.geo_interval.get() < Duration::from_mins(1) {
        return fail("proxies.health.geo_interval must be at least 1m");
    }
    if health.geo_mismatches == 0 {
        return fail("proxies.health.geo_mismatches must be at least 1");
    }
    if let Some(url) = &health.host_ip_url {
        http_url("proxies.health.host_ip_url", url, false)?;
    }
    if health.host_ip_refresh.get() < second {
        return fail("proxies.health.host_ip_refresh must be at least 1s");
    }
    if health.profile.trim().is_empty() {
        return fail("proxies.health.profile must not be empty");
    }
    if !["windows", "macos", "linux"].contains(&health.platform.as_str()) {
        return fail("proxies.health.platform must be windows, macos or linux");
    }

    if let Some(list) = &proxies.static_list {
        StaticProxy::parse_list(list.expose()).map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// An API root that a key is sent to: `https`, or plain `http` only to
/// this machine (a stand-in in a test). A key sent in clear to another
/// host would be anyone's on the way.
fn keyed_url(key: &str, value: &str) -> Result<(), String> {
    let parsed =
        url::Url::parse(value).map_err(|_| format!("{key} must be an absolute http(s) URL"))?;
    let local = match parsed.host() {
        Some(url::Host::Domain(name)) => name.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    };
    if parsed.scheme() == "https" || local {
        Ok(())
    } else {
        Err(format!(
            "{key} must use https: the provider's key is sent to it (plain http only to localhost)"
        ))
    }
}

/// An absolute http(s) URL with a host; API roots must end with a slash so
/// that paths can be appended.
fn http_url(key: &str, value: &str, root: bool) -> Result<(), String> {
    let parsed =
        url::Url::parse(value).map_err(|_| format!("{key} must be an absolute http(s) URL"))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(format!("{key} must be an absolute http(s) URL"));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(format!("{key} must not carry credentials"));
    }
    if root && !value.ends_with('/') {
        return Err(format!("{key} must end with a slash"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        ProviderChoice, ProxiesConfig, ReputationConfig, ResolvedProvider, StaticProxy,
        WebshareConfig, validate,
    };
    use crate::duration::HumanDuration;
    use crate::macros::test_support::assert_string_enum;
    use crate::secret::Secret;

    #[test]
    fn enum_names_are_stable() {
        assert_string_enum(
            ProviderChoice::ALL,
            ProviderChoice::as_str,
            &["auto", "webshare", "static", "list_url", "none"],
        );
        assert_string_enum(
            ResolvedProvider::ALL,
            ResolvedProvider::as_str,
            &["webshare", "static", "list_url", "none"],
        );
    }

    /// Security review: plain http is accepted for a stand-in on this
    /// machine only.
    #[test]
    fn an_api_root_on_this_machine_may_be_plain_http() {
        for root in [
            "http://127.0.0.1:8080/api/",
            "http://[::1]:8080/api/",
            "http://localhost:8080/api/",
        ] {
            let webshare = WebshareConfig {
                base_url: root.to_owned(),
                ..WebshareConfig::default()
            };
            let reputation = ReputationConfig {
                base_url: root.to_owned(),
                ..ReputationConfig::default()
            };
            assert_eq!(
                validate(&webshare, &reputation, &ProxiesConfig::default()),
                Ok(()),
                "{root}"
            );
        }
    }

    #[test]
    fn the_defaults_are_the_spec_defaults_and_validate() {
        let webshare = WebshareConfig::default();
        let reputation = ReputationConfig::default();
        let proxies = ProxiesConfig::default();

        assert_eq!(validate(&webshare, &reputation, &proxies), Ok(()));
        // §7.2: below 240 and 60 per minute.
        assert!(webshare.requests_per_minute < 240);
        assert!(webshare.list_requests_per_minute < 60);
        assert_eq!(webshare.base_url, "https://proxy.webshare.io/api/");
        // §7.3: N = 3, 1 min doubling to 1 h, M = 3, five a month.
        assert_eq!(proxies.failure_threshold, 3);
        assert_eq!(proxies.backoff_base, HumanDuration::from_mins(1));
        assert_eq!(proxies.backoff_cap, HumanDuration::from_hours(1));
        assert_eq!(proxies.backoff_cycles, 3);
        assert_eq!(proxies.replacements_per_month, 5);
        assert_eq!(proxies.replace_after, HumanDuration::from_hours(6));
        assert_eq!(proxies.sync_interval, HumanDuration::from_mins(10));
        // §7.4: five minutes jittered, reputation daily.
        assert_eq!(proxies.health.interval, HumanDuration::from_mins(5));
        assert_eq!(proxies.health.max_concurrent, 3);
        assert_eq!(proxies.health.profile, "chrome_149");
        assert_eq!(proxies.health.platform, "windows");
        assert_eq!(reputation.interval, HumanDuration::from_hours(24));
        assert_eq!(reputation.bad_score, 75);
        assert_eq!(reputation.bad_lookups, 2);
    }

    // One table of every bound: long, and better read in one piece.
    #[allow(clippy::too_many_lines)]
    #[test]
    fn out_of_range_values_are_rejected_by_name() {
        type Change = fn(&mut WebshareConfig, &mut ReputationConfig, &mut ProxiesConfig);
        let cases: &[(&str, Change)] = &[
            ("webshare.base_url", |w, _, _| {
                w.base_url = "ftp://x/".to_owned();
            }),
            ("webshare.base_url must end", |w, _, _| {
                w.base_url = "https://proxy.webshare.io/api".to_owned();
            }),
            ("webshare.base_url must not carry", |w, _, _| {
                w.base_url = "https://user:pw@proxy.webshare.io/api/".to_owned();
            }),
            // Security review: the root carries the provider's key.
            ("webshare.base_url must use https", |w, _, _| {
                w.base_url = "http://proxy.webshare.io/api/".to_owned();
            }),
            ("reputation.base_url must use https", |_, r, _| {
                r.base_url = "http://10.0.0.5/api/v2/".to_owned();
            }),
            ("webshare.page_size", |w, _, _| w.page_size = 0),
            ("webshare.page_size", |w, _, _| w.page_size = 101),
            ("webshare.requests_per_minute", |w, _, _| {
                w.requests_per_minute = 240;
            }),
            ("webshare.requests_per_minute", |w, _, _| {
                w.requests_per_minute = 0;
            }),
            ("webshare.list_requests_per_minute", |w, _, _| {
                w.list_requests_per_minute = 60;
            }),
            ("webshare.timeout", |w, _, _| {
                w.timeout = HumanDuration::from_secs(0);
            }),
            ("webshare.max_retries", |w, _, _| w.max_retries = 11),
            (
                "webshare.accepted_auto_replace[0] is not one of",
                |w, _, _| {
                    w.accepted_auto_replace = vec!["auto_replace_everything".to_owned()];
                },
            ),
            ("webshare.accepted_auto_replace names", |w, _, _| {
                w.accepted_auto_replace = vec![
                    "auto_replace_invalid_proxies".to_owned(),
                    "auto_replace_invalid_proxies".to_owned(),
                ];
            }),
            ("reputation.base_url", |_, r, _| {
                r.base_url = "not a url".to_owned();
            }),
            ("reputation.interval", |_, r, _| {
                r.interval = HumanDuration::from_mins(5);
            }),
            ("reputation.bad_score", |_, r, _| r.bad_score = 0),
            ("reputation.bad_score", |_, r, _| r.bad_score = 101),
            ("reputation.bad_lookups", |_, r, _| r.bad_lookups = 0),
            ("reputation.max_age_days", |_, r, _| r.max_age_days = 0),
            ("reputation.max_age_days", |_, r, _| r.max_age_days = 366),
            ("proxies.sync_interval", |_, _, p| {
                p.sync_interval = HumanDuration::from_secs(0);
            }),
            ("proxies.missing_syncs", |_, _, p| p.missing_syncs = 0),
            ("proxies.failure_threshold", |_, _, p| {
                p.failure_threshold = 0;
            }),
            ("proxies.backoff_base", |_, _, p| {
                p.backoff_base = HumanDuration::from_secs(0);
            }),
            ("proxies.backoff_cap", |_, _, p| {
                p.backoff_cap = HumanDuration::from_secs(30);
            }),
            ("proxies.backoff_cycles", |_, _, p| p.backoff_cycles = 0),
            ("proxies.health.interval", |_, _, p| {
                p.health.interval = HumanDuration::from_secs(0);
            }),
            ("proxies.health.jitter", |_, _, p| p.health.jitter = 1.0),
            ("proxies.health.jitter", |_, _, p| p.health.jitter = -0.1),
            ("proxies.health.jitter", |_, _, p| {
                p.health.jitter = f64::NAN;
            }),
            ("proxies.health.timeout", |_, _, p| {
                p.health.timeout = HumanDuration::from_secs(0);
            }),
            ("proxies.health.max_concurrent", |_, _, p| {
                p.health.max_concurrent = 0;
            }),
            ("proxies.health.echo_url", |_, _, p| {
                p.health.echo_url = Some("ipv4.webshare.io".to_owned());
            }),
            ("proxies.health.confirm_url", |_, _, p| {
                p.health.confirm_url = Some("file:///etc/passwd".to_owned());
            }),
            ("proxies.health.geo_url", |_, _, p| {
                p.health.geo_url = Some(String::new());
            }),
            ("proxies.health.geo_interval", |_, _, p| {
                p.health.geo_interval = HumanDuration::from_secs(5);
            }),
            ("proxies.health.geo_mismatches", |_, _, p| {
                p.health.geo_mismatches = 0;
            }),
            ("proxies.health.host_ip_url", |_, _, p| {
                p.health.host_ip_url = Some("http://".to_owned());
            }),
            ("proxies.health.host_ip_refresh", |_, _, p| {
                p.health.host_ip_refresh = HumanDuration::from_secs(0);
            }),
            ("proxies.health.profile", |_, _, p| {
                p.health.profile = " ".to_owned();
            }),
            ("proxies.health.platform", |_, _, p| {
                p.health.platform = "amiga".to_owned();
            }),
            ("static proxy list", |_, _, p| {
                p.static_list = Some(Secret::new("not-a-proxy-line"));
            }),
        ];
        for (needle, change) in cases {
            let mut webshare = WebshareConfig::default();
            let mut reputation = ReputationConfig::default();
            let mut proxies = ProxiesConfig::default();
            change(&mut webshare, &mut reputation, &mut proxies);

            let message = validate(&webshare, &reputation, &proxies).unwrap_err();

            assert!(message.contains(needle), "{needle}: {message}");
        }
    }

    #[test]
    fn the_optional_endpoints_can_be_switched_off() {
        let mut proxies = ProxiesConfig::default();
        proxies.health.confirm_url = None;
        proxies.health.geo_url = None;

        assert_eq!(
            validate(
                &WebshareConfig::default(),
                &ReputationConfig::default(),
                &proxies
            ),
            Ok(())
        );
    }

    #[test]
    fn the_line_format_is_the_one_webshare_downloads() {
        let proxies = StaticProxy::parse_list(
            "# exported 2026-10-08\n\
             198.51.100.10:8080:user-a:pass-a\n\
             \n\
             proxy.example.net:3128:user-b:pass-b:de\n",
        )
        .unwrap();

        assert_eq!(proxies.len(), 2);
        assert_eq!(proxies[0].id, "198.51.100.10:8080");
        assert_eq!(proxies[0].host, "198.51.100.10");
        assert_eq!(proxies[0].port, 8080);
        assert_eq!(proxies[0].username.expose(), "user-a");
        assert_eq!(proxies[0].password.expose(), "pass-a");
        assert_eq!(proxies[0].country, None);
        assert_eq!(proxies[1].id, "proxy.example.net:3128");
        assert_eq!(proxies[1].country.unwrap().as_str(), "DE");
        assert_eq!(StaticProxy::parse_list("").unwrap().len(), 0);
        assert_eq!(StaticProxy::parse_list("# nothing\n\n").unwrap().len(), 0);
    }

    /// F509: what stands before the first entry is no part of it, in either
    /// form.
    #[test]
    fn a_byte_order_mark_and_comments_before_a_list_change_nothing() {
        let lines = "198.51.100.10:8080:u:hunter2:AT\n198.51.100.11:8080:u:hunter2:AT\n";
        let yaml = "proxies:\n  - url: http://u:hunter2@198.51.100.10:8080\n    country: AT\n  \
                    - url: http://u:hunter2@198.51.100.11:8080\n    country: AT\n";
        for list in [lines, yaml] {
            for before in [
                "",
                "\u{feff}",
                "# my proxies\n",
                "\u{feff}# my proxies\r\n\r\n  # vienna\r\n",
            ] {
                let proxies = StaticProxy::parse_list(&format!("{before}{list}")).unwrap();
                let ids: Vec<&str> = proxies.iter().map(|proxy| proxy.id.as_str()).collect();
                assert_eq!(
                    ids,
                    ["198.51.100.10:8080", "198.51.100.11:8080"],
                    "{before:?}"
                );
                assert_eq!(proxies[0].host, "198.51.100.10");
            }
        }
        let document = format!("# my proxies\n--- # vienna\n{yaml}");
        assert_eq!(StaticProxy::parse_list(&document).unwrap().len(), 2);
        assert_eq!(StaticProxy::parse_list("\u{feff}").unwrap().len(), 0);
        // A proxy whose name is the YAML form's key.
        let named = StaticProxy::parse_list("# mine\nproxies:3128:u:hunter2\n").unwrap();
        assert_eq!(named[0].id, "proxies:3128");
    }

    /// F509: a comment behind an entry was part of its password. It is
    /// refused, in every shape of a line, and a password keeps its `#`.
    #[test]
    fn a_comment_behind_an_entry_is_refused_and_a_password_keeps_its_hash() {
        for line in [
            "198.51.100.10:8080 # vienna",
            "198.51.100.10:8080:u:hunter2  # vienna",
            "198.51.100.10:8080:u:hunter2\t# vienna",
            "198.51.100.10:8080:u:hunter2:AT #vienna",
            "198.51.100.10:8080:u:hunter2:AT:de-AT # vienna: at home",
        ] {
            let refused = StaticProxy::parse_list(&format!("# mine\n{line}\n")).unwrap_err();
            let said = refused.to_string();
            assert!(
                said.contains("line 2: there is a # behind a space"),
                "{said}"
            );
            assert!(
                !said.contains("hunter2") && !said.contains("vienna"),
                "{said}"
            );
        }
        for password in ["#hunter2", "hun#ter2", "hunter2#", "##"] {
            let line = format!("198.51.100.10:8080:u:{password}:AT");
            let proxies = StaticProxy::parse_list(&line).unwrap();
            assert_eq!(proxies[0].password.expose(), password);
        }
        let quoted = "proxies:\n  - host: 198.51.100.10\n    port: 8080 # the usual\n    \
                      username: u\n    password: \"hunter2 # no comment\"\n";
        let proxies = StaticProxy::parse_list(quoted).unwrap();
        assert_eq!(proxies[0].password.expose(), "hunter2 # no comment");
    }

    #[test]
    fn the_yaml_format_carries_everything() {
        let proxies = StaticProxy::parse_list(
            "proxies:
  - id: berlin-1
    host: 198.51.100.10
    port: 8080
    username: user
    password: \"pa:ss\"
    country: DE
    city: Berlin
    asn: AS64500
  - host: \"2001:db8::10\"
    port: 8081
    username: user
    password: other
",
        )
        .unwrap();

        assert_eq!(proxies.len(), 2);
        assert_eq!(proxies[0].id, "berlin-1");
        assert_eq!(proxies[0].password.expose(), "pa:ss");
        assert_eq!(proxies[0].country.unwrap().as_str(), "DE");
        assert_eq!(proxies[0].city.as_deref(), Some("Berlin"));
        assert_eq!(proxies[0].asn.as_deref(), Some("AS64500"));
        assert_eq!(proxies[1].id, "2001:db8::10:8081");
        assert_eq!(proxies[1].city, None);
        assert_eq!(StaticProxy::parse_list("proxies: []").unwrap().len(), 0);
    }

    /// An IPv6 address in brackets, as a URL has it, is the same address
    /// without them, which is what a connection is made to.
    #[test]
    fn an_ipv6_host_may_stand_in_brackets() {
        let list = |hosts: &[&str]| {
            let mut text = "proxies:\n".to_owned();
            for host in hosts {
                text.push_str("  - host: \"");
                text.push_str(host);
                text.push_str("\"\n    port: 8080\n");
            }
            StaticProxy::parse_list(&text)
        };
        let proxies = list(&["[2001:db8::10]", "2001:db8::11"]).unwrap();
        assert_eq!(proxies[0].host, "2001:db8::10");
        assert_eq!(proxies[0].id, "2001:db8::10:8080");
        assert_eq!(proxies[1].host, "2001:db8::11");
        assert!(list(&["[2001:db8::10]", "2001:db8::10"]).is_err());
    }

    // One table of every malformed entry: long, and better read in one piece.
    #[allow(clippy::too_many_lines)]
    #[test]
    fn malformed_lists_are_rejected_without_quoting_them() {
        let cases = [
            (
                "198.51.100.10:8080:user",
                "line 1: a user name and a password go together",
            ),
            // Its place kept, and empty: a variable of a template that was
            // not set.
            (
                "198.51.100.10:8080:user:",
                "entry 1: a user name and a password go together",
            ),
            (
                "proxies:\n  - host: a.example\n    port: 1\n    username: hunter2\n    password: \"\"\n",
                "entry 1: a user name and a password go together",
            ),
            // A key in front of the host is not part of the host.
            ("hunter2@a.example:8080", "entry 1: the host has an @ in it"),
            // A country in the place of the user name is told how to write it.
            ("198.51.100.10:8080:DE", "written host:port:::country"),
            ("198.51.100.10", "line 1: expected"),
            (
                "198.51.100.10:8080:user:hunter2:DE:de-DE:extra",
                "line 1: expected",
            ),
            (
                "198.51.100.10:8080:user:hunter2:DE:extra",
                "entry 1: locale is a BCP 47 tag",
            ),
            (
                "198.51.100.10:8080:user:hunter2:AT:de-DE",
                "entry 1: locale must carry entry 1: country",
            ),
            (
                "198.51.100.10:8080:user:hunter2:JP",
                "entry 1: country: no browser language list is known for JP",
            ),
            (
                "proxies:\n  - host: a.example\n    port: 1\n    username: u\n    password: hunter2\n    locale: de-AT\n",
                "entry 1: locale needs entry 1: country",
            ),
            (
                "proxies:\n  - host: a.example\n    port: 1\n    username: u\n    password: hunter2\n    country: AT\n    timezone: Europe/Atlantis\n",
                "entry 1: timezone is not an IANA time zone",
            ),
            (
                "proxies:\n  - host: a.example\n    port: 1\n    username: u\n    password: hunter2\n  - id: other\n    url: http://u:hunter2@A.example:1\n",
                "entry 2 repeats the proxy and login of entry 1",
            ),
            (
                "proxies:\n  - url: socks5://u:hunter2@a.example:1080\n",
                "entry 1: a SOCKS proxy is not supported",
            ),
            (
                "proxies:\n  - url: https://u:hunter2@a.example:443\n",
                "entry 1: the url's scheme must be http",
            ),
            (
                "proxies:\n  - url: http://u:hunter2@a.example\n",
                "entry 1: the url names no port",
            ),
            (
                // The password is no port, whatever it looks like.
                "proxies:\n  - url: http://u:80@a.example\n",
                "entry 1: the url names no port",
            ),
            (
                "proxies:\n  - url: http://u:hunter2@a.example:1/path\n",
                "entry 1: the url has a path",
            ),
            (
                "proxies:\n  - url: http://u:hunter2@a.example:1/?q=1\n",
                "entry 1: the url has a path",
            ),
            (
                "proxies:\n  - url: http://u@a.example:1\n",
                "entry 1: a user name and a password go together",
            ),
            (
                "proxies:\n  - url: http://u:hunter2%zz@a.example:1\n",
                "entry 1: the url's password is not text",
            ),
            (
                "proxies:\n  - url: http://u:hunter2%ff@a.example:1\n",
                "entry 1: the url's password is not text",
            ),
            (
                "proxies:\n  - url: not a url hunter2\n",
                "entry 1: the url is not a URL",
            ),
            (
                "proxies:\n  - url: http://u:hunter2@a.example:1\n    host: a.example\n",
                "entry 1: give either url, or host",
            ),
            (
                "ok.example:1:u:hunter2\n198.51.100.10:http:user:hunter2",
                "line 2: the port",
            ),
            (
                "198.51.100.10:8080:user:hunter2:Germany",
                "line 1: the country",
            ),
            ("198.51.100.10:0:user:hunter2", "entry 1: the port"),
            (":8080:user:hunter2", "entry 1: the host"),
            ("198.51.100.10:8080::hunter2", "entry 1: the user name"),
            (
                "198.51.100.10:8080:user:hunter2\n198.51.100.10:8080:other:hunter2",
                "entry 2 repeats",
            ),
            (
                "proxies:\n  - host: a.example\n    port: 1\n    username: u\n",
                "entry 1: a user name and a password go together",
            ),
            (
                "proxies:\n  - host: a.example\n    port: 1\n    password: hunter2\n",
                "entry 1: a user name and a password go together",
            ),
            // Written and empty, as an unset variable of a template leaves
            // them: not a proxy without a login.
            (
                "proxies:\n  - host: a.example\n    port: 1\n    username: \"\"\n    password: \"\"\n",
                "entry 1: the user name is empty",
            ),
            (
                "proxies:\n  - host: a.example\n",
                "entry 1: host and port are both needed",
            ),
            (
                "proxies:\n  - url: http://hunter2@a.example:1\n",
                "entry 1: a user name and a password go together",
            ),
            (
                "proxies:\n  - url: http://:hunter2@a.example:1\n",
                "entry 1: a user name and a password go together",
            ),
            (
                "proxies:\n  - host: a.example\n    port: 1\n    username: u\n    password: hunter2\n    extra: 1\n",
                "entry 1: unknown key, expected one of `id`, `url`",
            ),
            (
                "proxies: hunter2\n",
                "proxies: found a text, expected a list; the YAML form",
            ),
            // A key left out, so that the password stands as one.
            (
                "proxies:\n  - {host: a.example, port: 1, username: u, hunter2: }\n",
                "entry 1: unknown key",
            ),
            (
                "proxies:\n  - {host: a.example, port: 1}\n  - {host: b.example, port: hunter2}\n",
                "entry 2: port: found a text, expected a whole number from 0 to 65535",
            ),
            (
                "proxies:\n  - host: a.example\n    port: 1\n    username: u\n    password: 0123\n",
                "entry 1: password: found a number, expected a text",
            ),
            (
                "proxies:\n  - a.example:1:u:hunter2\n",
                "entry 1: found a text",
            ),
            (
                "proxies:\n  - host: a.example\n   port: hunter2\n",
                "line 3",
            ),
            (
                "proxies:\n  - id: \" \"\n    host: a.example\n    port: 1\n    username: u\n    password: hunter2\n",
                "entry 1: the id",
            ),
            (
                "proxies:\n  - host: \"http://a.example\"\n    port: 1\n    username: u\n    password: hunter2\n",
                "entry 1: the host",
            ),
        ];
        for (text, needle) in cases {
            let message = StaticProxy::parse_list(text).unwrap_err().to_string();

            assert!(message.contains(needle), "{needle}: {message}");
            assert!(!message.contains("hunter2"), "{message}");
        }
    }

    /// ADR 0013: an entry declares its country, and may declare a locale
    /// and a time zone, in both forms; a proxy may be written as a URL.
    #[test]
    fn an_entry_declares_where_it_is_and_what_its_persona_speaks() {
        let lines = StaticProxy::parse_list(
            "198.51.100.10:8080:user:pass:ch:fr-ch\n198.51.100.11:8080:user:pass:AT\n",
        )
        .unwrap();
        assert_eq!(lines[0].country.unwrap().as_str(), "CH");
        assert_eq!(lines[0].locale.as_deref(), Some("fr-CH"));
        assert_eq!(lines[0].timezone, None);
        assert_eq!(lines[1].locale, None);

        let yaml = StaticProxy::parse_list(
            "proxies:
  - id: chicago-1
    host: 198.51.100.20
    port: 8080
    username: user
    password: pass
    country: US
    locale: en-US
    timezone: America/Chicago
    city: Chicago
  - id: paris-1
    url: http://us%40er:pa%3Ass%2F%C3%A9@198.51.100.21:3128
    country: FR
  - url: http://user:pass@[2001:db8::21]:3128/
  - url: http://user:pass@proxy.example.net:3128
    country: AT
    locale: \"\"
",
        )
        .unwrap();
        assert_eq!(yaml.len(), 4);
        assert_eq!(yaml[0].timezone.as_deref(), Some("America/Chicago"));
        assert_eq!(yaml[0].locale.as_deref(), Some("en-US"));
        assert_eq!(yaml[0].city.as_deref(), Some("Chicago"));
        assert_eq!(yaml[1].id, "paris-1");
        assert_eq!(yaml[1].host, "198.51.100.21");
        assert_eq!(yaml[1].port, 3128);
        assert_eq!(yaml[1].username.expose(), "us@er");
        assert_eq!(yaml[1].password.expose(), "pa:ss/é");
        assert_eq!(yaml[2].host, "2001:db8::21");
        assert_eq!(yaml[2].id, "2001:db8::21:3128");
        assert_eq!(yaml[2].country, None);
        assert_eq!(yaml[3].host, "proxy.example.net");
        // An empty value declares nothing.
        assert_eq!(yaml[3].locale, None);

        // A gateway reaches many exits through one host and port: entries
        // that differ in their login are different proxies.
        let gateway = StaticProxy::parse_list(
            "proxies:
  - {id: a, host: gw.example.net, port: 7000, username: session-1, password: p}
  - {id: b, host: gw.example.net, port: 7000, username: session-2, password: p}
",
        )
        .unwrap();
        assert_eq!(gateway.len(), 2);
    }

    /// F73: a proxy that knows the host by its address takes no login, in
    /// every form of the list.
    #[test]
    fn a_url_may_name_port_80() {
        let proxies = StaticProxy::parse_list(
            "proxies:\n  - url: http://user:pass@a.example:80\n  - url: http://b.example:80/\n  \
             - url: http://user:pass@[2001:db8::80]:80\n",
        )
        .unwrap();
        let named: Vec<(&str, u16)> = proxies
            .iter()
            .map(|proxy| (proxy.host.as_str(), proxy.port))
            .collect();
        assert_eq!(
            named,
            [("a.example", 80), ("b.example", 80), ("2001:db8::80", 80)]
        );
        // An address that ends in 80 names no port.
        let error =
            StaticProxy::parse_list("proxies:\n  - url: http://[2001:db8::80]\n").unwrap_err();
        assert!(
            error.to_string().contains("the url names no port"),
            "{error}"
        );
    }

    #[test]
    fn an_entry_without_a_login_is_a_proxy_that_takes_none() {
        let lines = StaticProxy::parse_list(
            "198.51.100.10:8080\n198.51.100.11:8080:::at\n198.51.100.12:8080:::CH:fr-CH\n\
             198.51.100.13:8080::\n",
        )
        .unwrap();
        let yaml = StaticProxy::parse_list(
            "proxies:
  - {host: 198.51.100.10, port: 8080}
  - {host: 198.51.100.11, port: 8080, country: AT}
  - {url: \"http://198.51.100.12:8080\", country: CH, locale: fr-CH}
  - {url: \"http://198.51.100.13:8080/\"}
",
        )
        .unwrap();
        for list in [&lines, &yaml] {
            let read: Vec<_> = list
                .iter()
                .map(|proxy| {
                    assert!(proxy.username.is_empty() && proxy.password.is_empty());
                    let country = proxy.country.map(|country| country.to_string());
                    (proxy.host.as_str(), country, proxy.locale.as_deref())
                })
                .collect();
            assert_eq!(
                read,
                [
                    ("198.51.100.10", None, None),
                    ("198.51.100.11", Some("AT".to_owned()), None),
                    ("198.51.100.12", Some("CH".to_owned()), Some("fr-CH")),
                    ("198.51.100.13", None, None),
                ]
            );
        }

        // The same proxy twice is one address twice, whatever the ids say.
        let twice = "proxies:
  - {id: a, host: 198.51.100.10, port: 8080}
  - {id: b, host: 198.51.100.10, port: 8080}
";
        let error = StaticProxy::parse_list(twice).unwrap_err().to_string();
        assert!(error.contains("entry 2 repeats the proxy"), "{error}");
    }

    #[test]
    fn parsed_proxies_never_print_their_credentials() {
        let proxies = StaticProxy::parse_list("198.51.100.10:8080:user-a:hunter2").unwrap();

        let printed = format!("{proxies:?}");

        assert!(!printed.contains("hunter2"), "{printed}");
        assert!(!printed.contains("user-a"), "{printed}");
    }
}
