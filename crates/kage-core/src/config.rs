//! Configuration (spec §17): `kage.yaml` layered with environment variables
//! of the form `KAGE__SECTION__KEY=value`.
//!
//! Later layers win: built-in defaults, then the file, then the environment.
//!
//! # Secrets
//!
//! Secrets come only from the environment or from files mounted as Docker
//! secrets, never from `kage.yaml`:
//!
//! - `KAGE__DATABASE__URL=postgres://...` sets the value directly;
//! - `KAGE__DATABASE__URL_FILE=/run/secrets/database_url` names a file whose
//!   content is the value (one trailing newline is dropped).
//!
//! Setting both, or putting a secret in the file, is an error, and so is a
//! missing required secret. Secret values bypass the type guessing applied
//! to other environment values, so a token that looks like a number stays
//! the text it is. Every secret is a [`Secret`], which prints and serializes
//! as `[redacted]`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use figment::Figment;
use figment::error::Kind;
use figment::value::Value;
use serde::{Deserialize, Serialize};

use crate::domain::Engine;
use crate::duration::HumanDuration;
use crate::persona::{FirefoxGenerator, screen};
use crate::secret::Secret;
use crate::urlnorm::NormalizeOptions;

mod crawl;
pub mod declared;
mod egress;
mod extract;
mod http;
mod jobs;
mod list_url;
mod personas;
mod proxies;
mod scheduler;
mod server;
mod telemetry;

#[cfg(test)]
mod loader_tests;

pub use crawl::{
    CrawlConfig, DEFAULT_SKIPPED_EXTENSIONS, MAX_BACK_LIMIT, MAX_CRAWL_DEPTH, MAX_CRAWL_SEEDS,
    MAX_NEAR_DUPLICATE_BITS,
};
pub use egress::{
    DEFAULT_PLAIN_USER_AGENT, DirectEgressConfig, EgressConfig, EgressMode, MAX_DIRECT_PERSONAS,
    MAX_PLAIN_USER_AGENT, MAX_PRIVATE_NAMES,
};
pub use extract::{CacheConfig, ExtractConfig};
pub use http::{
    BrowserSelftestConfig, ChromiumEngineConfig, EnginesConfig, FirefoxEngineConfig, HttpConfig,
    HttpSelftestConfig, LikeHeadlessWarnConfig, MAX_REDIRECTS_LIMIT, MAX_SELFTEST_PAGES,
    MAX_SUBRESOURCE_CONCURRENCY, SelftestConfig, SelftestPageConfig, SelftestPageKind,
    SubresourceScope, SubresourcesConfig,
};
pub use jobs::{
    JobsConfig, MAX_JOB_ITEMS, MAX_WEBHOOK_RETRIES, MAX_WIND_DOWN,
    MIN_DEFAULT_QUEUED_ITEMS_PER_KEY, WebhooksConfig, origin_of,
};
pub use list_url::{ListSource, ListSourceError, ListUrlConfig};
pub use personas::{
    ActiveHoursConfig, ClockTime, DelayRange, GapConfig, InvalidClockTime, LANGUAGE_PLACEHOLDER,
    MAX_WARMUP_SITES, MAX_WARMUP_VISITS, PersonasConfig, SessionsConfig, VisitRange, WarmupConfig,
    WarmupSite, warmup_url,
};
pub use proxies::{
    ProviderChoice, ProxiesConfig, ProxyHealthConfig, ReputationConfig, ResolvedProvider,
    StaticListError, StaticProxy, WEBSHARE_AUTO_REPLACE_SETTINGS,
    WEBSHARE_GENERAL_LIMIT_PER_MINUTE, WEBSHARE_LIST_LIMIT_PER_MINUTE, WebshareConfig,
};
pub use scheduler::{
    BandwidthConfig, BrowserConfig, ClockRange, DepthRange, ForwarderConfig, MAX_ATTEMPT_TIMEOUT,
    MAX_INFLIGHT, MAX_PATIENCE, MIN_BROWSER_ATTEMPT_TIMEOUT, MIN_HTTP_ATTEMPT_TIMEOUT,
    MIN_PATIENCE, PatienceConfig, PauseConfig, PersonaDayConfig, SchedulerConfig,
    ServerErrorsConfig,
};
pub use server::{
    MAX_API_BODY_BYTES, MAX_HEADER_BYTES, MAX_METRICS_DOMAINS, MIN_HEADER_BYTES, SecurityConfig,
    ServerConfig,
};
pub use telemetry::TelemetryConfig;

/// Length of the master key in bytes; it is written as twice as many
/// hexadecimal characters.
pub const MASTER_KEY_BYTES: usize = 32;

/// Prefix of every configuration environment variable.
pub const ENV_PREFIX: &str = "KAGE__";

/// Separator between the section and the key in an environment variable.
const ENV_SEPARATOR: &str = "__";

/// Suffix that turns a secret's variable into "read the value from this file".
const FILE_SUFFIX: &str = "_FILE";

/// One secret the configuration knows about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SecretSpec {
    /// Its place in the configuration, for example `database.url`.
    pub key: &'static str,
    /// The environment variable that sets it.
    pub env: &'static str,
    /// Whether startup fails without it.
    pub required: bool,
}

/// Every secret (spec §17).
pub const SECRETS: [SecretSpec; 7] = [
    SecretSpec {
        key: "database.url",
        env: "KAGE__DATABASE__URL",
        required: true,
    },
    SecretSpec {
        key: "sidecar.token",
        env: "KAGE__SIDECAR__TOKEN",
        required: true,
    },
    SecretSpec {
        key: "secrets.master_key",
        env: "KAGE__SECRETS__MASTER_KEY",
        required: true,
    },
    // Required when `proxies.provider` is `webshare`; with `auto` its
    // presence selects the Webshare provider.
    SecretSpec {
        key: "webshare.api_key",
        env: "KAGE__WEBSHARE__API_KEY",
        required: false,
    },
    // Reputation lookups stay disabled without it (open item O3).
    SecretSpec {
        key: "reputation.abuseipdb_key",
        env: "KAGE__REPUTATION__ABUSEIPDB_KEY",
        required: false,
    },
    // A fixed proxy list with credentials, for tests and other vendors.
    // Required when `proxies.provider` is `static`.
    SecretSpec {
        key: "proxies.static_list",
        env: "KAGE__PROXIES__STATIC_LIST",
        required: false,
    },
    // Where proxy lists are served: the URLs hold tokens. Required when
    // `proxies.provider` is `list_url`.
    SecretSpec {
        key: "list_url.sources",
        env: "KAGE__LIST_URL__SOURCES",
        required: false,
    },
];

/// Why the configuration could not be loaded. No variant ever carries a
/// secret value.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// The configuration file could not be read.
    #[error("cannot read the configuration file {}: {source}", path.display())]
    Read {
        /// The file.
        path: PathBuf,
        /// The I/O error.
        source: std::io::Error,
    },
    /// A secret is set in the configuration file.
    #[error(
        "{key} is a secret and must not be set in {}; set {env} or {env}_FILE instead",
        file.display()
    )]
    SecretInFile {
        /// The configuration key.
        key: &'static str,
        /// The variable to use instead.
        env: &'static str,
        /// The offending file.
        file: PathBuf,
    },
    /// A secret is set both directly and through a file.
    #[error("{env} and {env}_FILE are both set; set only one")]
    SecretConflict {
        /// The secret's variable.
        env: &'static str,
    },
    /// The file named by a `_FILE` variable could not be read. The path is
    /// not said: it is the secret itself where that was written there (F511).
    #[error(
        "{env}_FILE names a file that cannot be read: {source} (it takes the path of a file \
         that holds the secret, never the secret itself)"
    )]
    SecretFile {
        /// The secret's variable.
        env: &'static str,
        /// The I/O error.
        source: std::io::Error,
    },
    /// Required secrets are missing.
    #[error("missing required secret(s): {}", .0.join(", "))]
    MissingSecrets(Vec<&'static str>),
    /// An environment variable with the `KAGE__` prefix does not name a key.
    #[error(
        "environment variable {0} does not name a configuration key; expected KAGE__SECTION__KEY"
    )]
    InvalidEnvKey(String),
    /// The merged configuration has a wrong type, an unknown key or a value
    /// that is out of range.
    #[error("invalid configuration: {0}")]
    Invalid(String),
}

/// The Postgres connection.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DatabaseConfig {
    /// Connection URL. Secret: `KAGE__DATABASE__URL`.
    pub url: Secret,
    /// Largest number of pooled connections.
    #[serde(default = "default_max_connections")]
    pub max_connections: u32,
    /// How long to wait for a connection.
    #[serde(default = "default_connect_timeout")]
    pub connect_timeout: HumanDuration,
}

const fn default_max_connections() -> u32 {
    10
}

const fn default_connect_timeout() -> HumanDuration {
    HumanDuration::from_secs(10)
}

/// The browser sidecars (spec §10.1).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SidecarConfig {
    /// Shared secret sent as `X-Kage-Sidecar-Token`. Secret:
    /// `KAGE__SIDECAR__TOKEN`.
    pub token: Secret,
    /// Base URL of the Chromium sidecar on the compose network.
    #[serde(default = "default_chromium_url")]
    pub chromium_url: String,
    /// Base URL of the Firefox sidecar on the compose network.
    #[serde(default = "default_firefox_url")]
    pub firefox_url: String,
    /// How long a connection to a sidecar may take.
    #[serde(default = "default_sidecar_connect_timeout")]
    pub connect_timeout: HumanDuration,
    /// How long one sidecar call may take, the navigation it runs
    /// included. It must be longer than the longest attempt (spec §8.4:
    /// 300 s), or Kage gives up on a page the browser is still loading.
    #[serde(default = "default_sidecar_timeout")]
    pub timeout: HumanDuration,
    /// How often a call is tried again when the connection to the
    /// sidecar could not be made at all. A request that reached the
    /// sidecar is never repeated.
    #[serde(default = "default_sidecar_connect_retries")]
    pub connect_retries: u32,
}

/// Most connection retries a sidecar call may be given.
pub const MAX_SIDECAR_CONNECT_RETRIES: u32 = 10;

fn default_chromium_url() -> String {
    "http://browser-chromium:8090".to_owned()
}

fn default_firefox_url() -> String {
    "http://browser-firefox:8090".to_owned()
}

const fn default_sidecar_connect_timeout() -> HumanDuration {
    HumanDuration::from_secs(5)
}

const fn default_sidecar_timeout() -> HumanDuration {
    HumanDuration::from_secs(330)
}

const fn default_sidecar_connect_retries() -> u32 {
    3
}

/// Keys for data encrypted at rest.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretsConfig {
    /// Key that encrypts proxy credentials: 32 random bytes written as 64
    /// hexadecimal characters. Secret: `KAGE__SECRETS__MASTER_KEY`.
    pub master_key: Secret,
}

impl SecretsConfig {
    /// The master key as bytes, or `None` when the text is not exactly 64
    /// hexadecimal characters. A loaded [`Config`] always has a valid key.
    pub fn master_key_bytes(&self) -> Option<[u8; MASTER_KEY_BYTES]> {
        let text = self.master_key.expose().as_bytes();
        if text.len() != MASTER_KEY_BYTES * 2 {
            return None;
        }
        let mut key = [0_u8; MASTER_KEY_BYTES];
        let (pairs, _) = text.as_chunks::<2>();
        for (byte, pair) in key.iter_mut().zip(pairs) {
            let pair = std::str::from_utf8(pair).ok()?;
            // `from_str_radix` would also accept a sign.
            if !pair.bytes().all(|digit| digit.is_ascii_hexdigit()) {
                return None;
            }
            *byte = u8::from_str_radix(pair, 16).ok()?;
        }
        Some(key)
    }
}

/// The policy files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PoliciesConfig {
    /// Directory holding `domains.yaml`, `block-signatures.yaml` and
    /// `pacing-profiles.yaml`.
    #[serde(default = "default_policies_dir")]
    pub dir: PathBuf,
    /// Reload the files when they change on disk.
    #[serde(default = "default_true")]
    pub hot_reload: bool,
}

fn default_policies_dir() -> PathBuf {
    PathBuf::from("policies")
}

const fn default_true() -> bool {
    true
}

impl Default for PoliciesConfig {
    fn default() -> Self {
        Self {
            dir: default_policies_dir(),
            hot_reload: true,
        }
    }
}

/// The artifact store (spec §18).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactsConfig {
    /// Directory the blobs live in.
    #[serde(default = "default_artifacts_dir")]
    pub dir: PathBuf,
    /// Days an artifact is kept.
    #[serde(default = "default_retention_days")]
    pub retention_days: u32,
    /// Text bodies at least this large are gzip-compressed on disk.
    #[serde(default = "default_gzip_min_bytes")]
    pub gzip_min_bytes: u64,
    /// How often the retention job runs.
    #[serde(default = "default_sweep_interval")]
    pub sweep_interval: HumanDuration,
}

fn default_artifacts_dir() -> PathBuf {
    PathBuf::from("artifacts")
}

const fn default_retention_days() -> u32 {
    14
}

const fn default_gzip_min_bytes() -> u64 {
    1024
}

const fn default_sweep_interval() -> HumanDuration {
    HumanDuration::from_hours(1)
}

impl Default for ArtifactsConfig {
    fn default() -> Self {
        Self {
            dir: default_artifacts_dir(),
            retention_days: default_retention_days(),
            gzip_min_bytes: default_gzip_min_bytes(),
            sweep_interval: default_sweep_interval(),
        }
    }
}

impl ArtifactsConfig {
    /// How long an artifact is kept.
    pub fn retention(&self) -> Duration {
        Duration::from_secs(u64::from(self.retention_days) * 24 * 60 * 60)
    }
}

/// The effective configuration.
///
/// `Debug` and `Serialize` are safe to print: every secret shows as `[redacted]`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// The HTTP server.
    #[serde(default)]
    pub server: ServerConfig,
    /// The Postgres connection.
    pub database: DatabaseConfig,
    /// The browser sidecars.
    pub sidecar: SidecarConfig,
    /// Keys for data encrypted at rest.
    pub secrets: SecretsConfig,
    /// The Webshare account.
    #[serde(default)]
    pub webshare: WebshareConfig,
    /// The proxy lists served at a URL.
    #[serde(default)]
    pub list_url: ListUrlConfig,
    /// IP reputation lookups.
    #[serde(default)]
    pub reputation: ReputationConfig,
    /// The proxy pool.
    #[serde(default)]
    pub proxies: ProxiesConfig,
    /// Which connection carries the traffic, and where level 0 leaves from
    /// (spec §25).
    #[serde(default)]
    pub egress: EgressConfig,
    /// The http path.
    #[serde(default)]
    pub http: HttpConfig,
    /// Self-tests.
    #[serde(default)]
    pub selftest: SelftestConfig,
    /// The browser engines.
    #[serde(default)]
    pub engines: EnginesConfig,
    /// Personas.
    #[serde(default)]
    pub personas: PersonasConfig,
    /// Sessions.
    #[serde(default)]
    pub sessions: SessionsConfig,
    /// The scheduler.
    #[serde(default)]
    pub scheduler: SchedulerConfig,
    /// A browser attempt.
    #[serde(default)]
    pub browser: BrowserConfig,
    /// The bandwidth budget of the proxy plan.
    #[serde(default)]
    pub bandwidth: BandwidthConfig,
    /// The forwarder every persona's traffic leaves through.
    #[serde(default)]
    pub forwarder: ForwarderConfig,
    /// Jobs: batches and flows worked in the background.
    #[serde(default)]
    pub jobs: JobsConfig,
    /// Webhooks: where and how a job's events are delivered.
    #[serde(default)]
    pub webhooks: WebhooksConfig,
    /// Crawls: jobs that read a site by following its links.
    #[serde(default)]
    pub crawl: CrawlConfig,
    /// Extraction: what `include: ["extract"]` returns.
    #[serde(default)]
    pub extract: ExtractConfig,
    /// The response cache.
    #[serde(default)]
    pub cache: CacheConfig,
    /// The policy files.
    #[serde(default)]
    pub policies: PoliciesConfig,
    /// The artifact store.
    #[serde(default)]
    pub artifacts: ArtifactsConfig,
    /// The SSRF guard and what a result may reveal.
    #[serde(default)]
    pub security: SecurityConfig,
    /// URL normalization.
    #[serde(default)]
    pub urls: NormalizeOptions,
    /// Traces: where the spans of the process go.
    #[serde(default)]
    pub telemetry: TelemetryConfig,
}

impl Config {
    /// Loads the configuration from an optional YAML file and the given
    /// environment variables. Pass [`process_env`] for the real environment.
    ///
    /// # Errors
    ///
    /// Fails when the file cannot be read, a secret is misplaced or missing,
    /// or the merged configuration is invalid.
    pub fn load(
        file: Option<&Path>,
        env: impl IntoIterator<Item = (String, String)>,
    ) -> Result<Self, ConfigError> {
        // The defaults are the first layer, so that a member of an object
        // can be set alone, by the file or by the environment, and the
        // others keep their default (F132). No key of the configuration is
        // a map, so an object that is merged is always a struct's.
        let mut figment = Figment::from(figment::providers::Serialized::defaults(defaults()?));
        let mut in_file = Figment::new();

        if let Some(path) = file {
            let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
                path: path.to_path_buf(),
                source,
            })?;
            let document = crate::yaml::Yaml::read(&text).map_err(|error| {
                ConfigError::Invalid(format!("{error} (from {})", path.display()))
            })?;
            in_file = Figment::from(document);
            for secret in SECRETS {
                if in_file.find_value(secret.key).is_ok() {
                    return Err(ConfigError::SecretInFile {
                        key: secret.key,
                        env: secret.env,
                        file: path.to_path_buf(),
                    });
                }
            }
            figment = figment.merge(&in_file);
        }

        let mut secret_values: Vec<(SecretSpec, Option<String>, Option<PathBuf>)> =
            SECRETS.iter().map(|spec| (*spec, None, None)).collect();
        // Which variable set which key, so that a refusal can name it.
        let mut from_env: Vec<(String, String)> = Vec::new();

        for (name, value) in env {
            if !name.starts_with(ENV_PREFIX) {
                continue;
            }
            let slot = secret_values.iter_mut().find(|(spec, _, _)| {
                name == spec.env || name.strip_suffix(FILE_SUFFIX) == Some(spec.env)
            });
            if let Some((spec, direct, from_file)) = slot {
                // An empty variable is how compose passes an optional secret
                // that is not set, in either form, so it is no value and
                // must not clash with the other form.
                let value = Some(value).filter(|value| !value.is_empty());
                if name == spec.env {
                    *direct = value;
                } else {
                    *from_file = value.map(PathBuf::from);
                }
                continue;
            }
            let key = env_key(&name)?;
            // `null` is what it is in the file: no value, which switches
            // off what an optional key does (F137).
            let value: Value = if value.trim() == NULL {
                Value::Empty(figment::value::Tag::Default, figment::value::Empty::None)
            } else {
                match value.parse() {
                    Ok(value) => value,
                    Err(infallible) => match infallible {},
                }
            };
            from_env.push((key.clone(), name));
            figment = figment.merge((key, value));
        }

        let mut missing = Vec::new();
        let mut static_list_file = None;
        for (spec, direct, from_file) in secret_values {
            let path = from_file.clone();
            // The variable the operator set: `KAGE__X`, or `KAGE__X_FILE`.
            let named = if from_file.is_some() {
                format!("{}{FILE_SUFFIX}", spec.env)
            } else {
                spec.env.to_owned()
            };
            let value = match (direct, from_file) {
                (Some(_), Some(_)) => return Err(ConfigError::SecretConflict { env: spec.env }),
                (Some(value), None) => Some(value),
                (None, Some(path)) => Some(read_secret_file(spec.env, &path)?),
                (None, None) => None,
            };
            // The declared list is read again from its file at every sync
            // (ADR 0013), so its path is kept.
            if spec.key == "proxies.static_list" {
                static_list_file = path;
            }
            // An empty secret is a mistake, not a value. A file named for
            // the declared list is one all the same, with no entry in it:
            // without it its proxies would be a former provider's (F508).
            let declared = spec.key == "proxies.static_list" && static_list_file.is_some();
            match value.filter(|value| declared || !value.is_empty()) {
                Some(value) => {
                    from_env.push((spec.key.to_owned(), named));
                    figment = figment.merge((spec.key, value));
                }
                None if spec.required => missing.push(spec.env),
                None => {}
            }
        }
        if !missing.is_empty() {
            return Err(ConfigError::MissingSecrets(missing));
        }
        sections_are_sections(&in_file, &from_env, file)?;

        let mut config: Self = figment.extract().map_err(|error| {
            ConfigError::Invalid(crate::yaml::explain_from(error, |path| {
                value_origin(path, &from_env, &in_file, file)
            }))
        })?;
        config.proxies.static_list_file = static_list_file;
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<(), ConfigError> {
        let invalid = |message: &str| Err(ConfigError::Invalid(message.to_owned()));
        let database_url = self.database.url.expose();
        if !(database_url.starts_with("postgres://") || database_url.starts_with("postgresql://")) {
            return invalid("database.url must start with postgres:// or postgresql://");
        }
        database_parameters(database_url)?;
        if self.database.max_connections == 0
            || self.database.max_connections > MAX_DATABASE_CONNECTIONS
        {
            return Err(ConfigError::Invalid(format!(
                "database.max_connections must be between 1 and {MAX_DATABASE_CONNECTIONS}"
            )));
        }
        if self.database.connect_timeout.get().is_zero() {
            return invalid("database.connect_timeout must be longer than zero");
        }
        // A bound the program can count a date with: beyond it every
        // artifact's deadline overflowed and every fetch panicked (api-08).
        if self.artifacts.retention_days == 0
            || u64::from(self.artifacts.retention_days) > crate::duration::MAX_DAYS
        {
            return Err(ConfigError::Invalid(format!(
                "artifacts.retention_days must be between 1 and {}",
                crate::duration::MAX_DAYS
            )));
        }
        if self.artifacts.sweep_interval.get() < Duration::from_secs(1) {
            return invalid("artifacts.sweep_interval must be at least 1s");
        }
        if self.policies.dir.as_os_str().is_empty() {
            return invalid("policies.dir must not be empty");
        }
        if self.artifacts.dir.as_os_str().is_empty() {
            return invalid("artifacts.dir must not be empty");
        }
        for (key, value) in [
            ("sidecar.chromium_url", &self.sidecar.chromium_url),
            ("sidecar.firefox_url", &self.sidecar.firefox_url),
        ] {
            sidecar_url(key, value)?;
        }
        if self.sidecar.connect_timeout.get().is_zero() {
            return invalid("sidecar.connect_timeout must be longer than zero");
        }
        if self.sidecar.timeout.get() < Duration::from_secs(1) {
            return invalid("sidecar.timeout must be at least 1s");
        }
        if self.sidecar.connect_retries > MAX_SIDECAR_CONNECT_RETRIES {
            return Err(ConfigError::Invalid(format!(
                "sidecar.connect_retries must be at most {MAX_SIDECAR_CONNECT_RETRIES}"
            )));
        }
        if self.secrets.master_key_bytes().is_none() {
            return invalid(
                "secrets.master_key must be 32 random bytes written as 64 hexadecimal characters",
            );
        }
        server::validate(&self.server).map_err(ConfigError::Invalid)?;
        proxies::validate(&self.webshare, &self.reputation, &self.proxies)
            .map_err(ConfigError::Invalid)?;
        list_url::validate(&self.list_url).map_err(ConfigError::Invalid)?;
        http::validate(&self.http, &self.selftest, &self.engines).map_err(ConfigError::Invalid)?;
        personas::validate(&self.personas, &self.sessions).map_err(ConfigError::Invalid)?;
        scheduler::validate(
            &self.scheduler,
            &self.browser,
            &self.bandwidth,
            &self.forwarder,
            self.sidecar.timeout.get(),
        )
        .map_err(ConfigError::Invalid)?;
        self.the_forwarder_gives_up_first()?;
        jobs::validate(&self.jobs, &self.webhooks).map_err(ConfigError::Invalid)?;
        self.a_job_keeps_its_session()?;
        crawl::validate(&self.crawl).map_err(ConfigError::Invalid)?;
        telemetry::validate(&self.telemetry).map_err(ConfigError::Invalid)?;
        egress::validate(&self.egress).map_err(ConfigError::Invalid)?;
        self.host_engines()?;
        self.firefox_generator()?;
        extract::validate(self.extract, &self.cache, self.artifacts.retention_days)
            .map_err(ConfigError::Invalid)?;
        self.provider_secret()
    }

    /// The forwarder is done with a proxy that does not answer before the
    /// http path's client gives up (F517): only the forwarder knows that it
    /// was the proxy, and what it says after that nobody hears.
    fn the_forwarder_gives_up_first(&self) -> Result<(), ConfigError> {
        let (client, forwarder) = (self.http.connect_timeout, self.forwarder.connect_timeout);
        if client.get() > forwarder.get() {
            return Ok(());
        }
        Err(ConfigError::Invalid(format!(
            "http.connect_timeout ({client}) must be longer than forwarder.connect_timeout \
             ({forwarder}): otherwise a proxy that does not answer counts as the site's failure"
        )))
    }

    /// A job that is worked counts as use of its session, and says so as it
    /// renews its lease, every third of it: a session that lives as long as
    /// the lease outlives a renewal that is late, and one that ends sooner
    /// ends under its own job (F607).
    fn a_job_keeps_its_session(&self) -> Result<(), ConfigError> {
        let (idle, lease) = (self.sessions.idle_ttl, self.jobs.lease);
        if idle >= lease {
            return Ok(());
        }
        Err(ConfigError::Invalid(format!(
            "sessions.idle_ttl ({idle}) must not be shorter than jobs.lease ({lease}): \
             otherwise a session ends while its own job is worked"
        )))
    }

    /// The provider the operator named has the secret it reads with.
    fn provider_secret(&self) -> Result<(), ConfigError> {
        match self.proxies.provider {
            ProviderChoice::Webshare if self.webshare.api_key.is_none() => {
                return Err(ConfigError::MissingSecrets(vec!["KAGE__WEBSHARE__API_KEY"]));
            }
            ProviderChoice::Static if self.proxies.static_list.is_none() => {
                return Err(ConfigError::MissingSecrets(vec![
                    "KAGE__PROXIES__STATIC_LIST",
                ]));
            }
            ProviderChoice::ListUrl if self.list_url.sources.is_none() => {
                return Err(ConfigError::MissingSecrets(vec!["KAGE__LIST_URL__SOURCES"]));
            }
            _ => {}
        }
        Ok(())
    }

    /// The second Firefox generator makes no Linux persona (ADR 0019): a
    /// mix that asks for one could never be served. macOS is: the first
    /// generator makes those whatever is set.
    fn firefox_generator(&self) -> Result<(), ConfigError> {
        let generator = self.engines.firefox.generator;
        let lacking = self.personas.mix.iter().find(|entry| {
            generator == FirefoxGenerator::Camoufox
                && entry.engine == Engine::Firefox
                && screen::classes(entry.engine, entry.os, generator.for_os(entry.os)).is_empty()
        });
        match lacking {
            Some(entry) => Err(ConfigError::Invalid(format!(
                "engines.firefox.generator is camoufox, which makes no {} persona, and \
                 personas.mix asks for one",
                entry.os.as_str()
            ))),
            None => Ok(()),
        }
    }

    /// The engines of the host personas are among the mix's: they are drawn
    /// from it, and an engine it lacks could never be given one (F137).
    fn host_engines(&self) -> Result<(), ConfigError> {
        if self.egress.mode != EgressMode::Direct {
            return Ok(());
        }
        let Some(engines) = &self.egress.direct.engines else {
            return Ok(());
        };
        match engines.iter().find(|engine| {
            !self
                .personas
                .mix
                .iter()
                .any(|entry| entry.engine == **engine)
        }) {
            Some(missing) => Err(ConfigError::Invalid(format!(
                "egress.direct.engines names {}, which personas.mix does not: the host \
                 personas are drawn from the mix, so none could ever be made",
                missing.as_str()
            ))),
            None => Ok(()),
        }
    }

    /// The SSRF guard of a target, in every place a name is judged: the
    /// address asked for, a redirect, a sitemap, what a browser asked for.
    /// It knows the operator's own names under `egress.mode: direct` (F613).
    pub fn ssrf(&self) -> crate::ssrf::SsrfPolicy {
        self.security
            .ssrf()
            .with_private_names(self.egress.private_names())
    }

    /// The kinds of persona this installation makes: the entries of
    /// `personas.mix` that have a weight and, under `egress.mode: direct`,
    /// one of the engines that `egress.direct.engines` names.
    pub fn persona_mix(&self) -> Vec<crate::persona::mix::MixEntry> {
        let named = match self.egress.mode {
            EgressMode::Direct => self.egress.direct.engines.as_deref(),
            EgressMode::Proxies => None,
        };
        let made = self.personas.mix.iter().filter(|entry| {
            entry.weight > 0 && named.is_none_or(|engines| engines.contains(&entry.engine))
        });
        made.copied().collect()
    }

    /// The proxy provider in force. `auto` resolves to Webshare when its API
    /// key is set, else to the static list when one is set, else to the
    /// lists served at a URL when sources are set, else to none.
    pub const fn proxy_provider(&self) -> ResolvedProvider {
        match self.proxies.provider {
            ProviderChoice::Webshare => ResolvedProvider::Webshare,
            ProviderChoice::Static => ResolvedProvider::Static,
            ProviderChoice::ListUrl => ResolvedProvider::ListUrl,
            ProviderChoice::None => ResolvedProvider::None,
            ProviderChoice::Auto => {
                if self.webshare.api_key.is_some() {
                    ResolvedProvider::Webshare
                } else if self.proxies.static_list.is_some() {
                    ResolvedProvider::Static
                } else if self.list_url.sources.is_some() {
                    ResolvedProvider::ListUrl
                } else {
                    ResolvedProvider::None
                }
            }
        }
    }

    /// The effective configuration as JSON with every secret redacted. This
    /// is what `kage config check` prints.
    pub fn redacted(&self) -> serde_json::Value {
        // Serializing plain structs into a JSON value cannot fail.
        serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
    }
}

/// What an environment variable says to set a key to nothing, as `null`
/// in the file does.
const NULL: &str = "null";

/// Most connections the database pool may be given: far beyond what a
/// Postgres serves by default (100), short of what the process can hold.
pub const MAX_DATABASE_CONNECTIONS: u32 = 1000;

/// The parameters of a database URL the Postgres driver reads (sqlx
/// 0.9.1, `PgConnectOptions::parse_from_url`); `options[...]` besides.
const DATABASE_PARAMETERS: [&str; 18] = [
    "sslmode",
    "ssl-mode",
    "sslrootcert",
    "ssl-root-cert",
    "ssl-ca",
    "sslcert",
    "ssl-cert",
    "sslkey",
    "ssl-key",
    "statement-cache-capacity",
    "host",
    "hostaddr",
    "port",
    "dbname",
    "user",
    "password",
    "application_name",
    "options",
];

/// A sidecar's URL: plain http on the compose network, without a path and
/// without credentials (F133). The URL is not repeated in a refusal: it
/// would show the password.
fn sidecar_url(key: &str, value: &str) -> Result<(), ConfigError> {
    let parsed = url::Url::parse(value).ok();
    if parsed
        .as_ref()
        .is_some_and(|url| !url.username().is_empty() || url.password().is_some())
    {
        return Err(ConfigError::Invalid(format!(
            "{key} must not carry credentials: the sidecar takes its token from sidecar.token"
        )));
    }
    let plain_http = parsed
        .is_some_and(|url| url.scheme() == "http" && url.host_str().is_some() && url.path() == "/");
    if !plain_http {
        return Err(ConfigError::Invalid(format!(
            "{key} must be an http:// URL without a path: a sidecar listens on the compose \
             network only"
        )));
    }
    Ok(())
}

/// Refuses a parameter of the database URL that the driver does not read:
/// it would ignore it and log its value, a password that was put under a
/// misspelt name included (F133). The refusal names the parameter, never
/// its value.
fn database_parameters(database_url: &str) -> Result<(), ConfigError> {
    let Ok(url) = url::Url::parse(database_url) else {
        // The driver says what is wrong with it, without its value.
        return Ok(());
    };
    for (index, (name, _)) in url.query_pairs().enumerate() {
        let known = DATABASE_PARAMETERS.contains(&name.as_ref())
            || (name.starts_with("options[") && name.ends_with(']'));
        if !known {
            // A `?` in a password that is not escaped begins the parameters.
            let shown = if crate::yaml::is_a_name(&name) {
                format!("{name:?}")
            } else {
                format!("number {}", index + 1)
            };
            return Err(ConfigError::Invalid(format!(
                "database.url: the parameter {shown} is not one the Postgres driver reads \
                 ({}, options[...]); it would be ignored and its value written to the log",
                DATABASE_PARAMETERS.join(", ")
            )));
        }
    }
    Ok(())
}

/// The defaults of every key, as the first layer of the configuration: the
/// configuration with stand-ins for the secrets it requires, without the
/// secrets.
fn defaults() -> Result<serde_json::Value, ConfigError> {
    let stand_in = Figment::new()
        .merge(("database.url", "postgres://defaults"))
        .merge(("sidecar.token", "defaults"))
        .merge(("secrets.master_key", "0".repeat(MASTER_KEY_BYTES * 2)));
    let config: Config = stand_in
        .extract()
        .map_err(|error| ConfigError::Invalid(crate::yaml::explain(error)))?;
    let mut tree = serde_json::to_value(&config)
        .map_err(|error| ConfigError::Invalid(format!("the defaults do not serialize: {error}")))?;
    for secret in SECRETS {
        if let Some((section, key)) = secret.key.split_once('.')
            && let Some(section) = tree
                .get_mut(section)
                .and_then(serde_json::Value::as_object_mut)
        {
            section.remove(key);
        }
    }
    Ok(tree)
}

/// Refuses a section of the file that holds something else, a text most of
/// all, where a space is missing after a key. A variable that sets a key of
/// that section would replace it, and what the operator wrote there would be
/// dropped without a word (F511); without one the reading refuses it.
fn sections_are_sections(
    in_file: &Figment,
    from_env: &[(String, String)],
    file: Option<&Path>,
) -> Result<(), ConfigError> {
    for (key, _) in from_env {
        let mut path = Vec::new();
        for section in key.split('.') {
            path.push(section.to_owned());
            // The last one is the key itself, which the variable wins.
            let written = path.join(".");
            if written == *key {
                break;
            }
            match in_file.find_value(&written) {
                Err(_) | Ok(Value::Dict(..) | Value::Empty(..)) => {}
                Ok(other) => {
                    let mut error =
                        figment::Error::from(Kind::InvalidType(other.to_actual(), "a map".into()));
                    error.path = path;
                    return Err(ConfigError::Invalid(crate::yaml::explain_from(
                        error,
                        |path| value_origin(path, from_env, in_file, file),
                    )));
                }
            }
        }
    }
    Ok(())
}

/// Where the value at `path` came from, for a refusal's message: the
/// environment variable that set it or a key above it (the environment
/// wins over the file); else, unless the file holds it, a variable that set a
/// key below it, which made a section there that Kage does not have (F677);
/// else the configuration file when one was read. The defaults are never
/// refused, so nothing else is left.
fn value_origin(
    path: &[String],
    from_env: &[(String, String)],
    in_file: &Figment,
    file: Option<&Path>,
) -> Option<String> {
    let dotted = path.join(".");
    let is_below = |key: &str, section: &str| {
        key.strip_prefix(section)
            .is_some_and(|rest| rest.starts_with('.'))
    };
    from_env
        .iter()
        .filter(|(key, _)| dotted == *key || is_below(&dotted, key))
        .max_by_key(|(key, _)| key.len())
        .or_else(|| {
            // The first by name of several: the next is named once it is gone.
            from_env
                .iter()
                .filter(|(key, _)| is_below(key, &dotted))
                .min()
                .filter(|_| in_file.find_value(&dotted).is_err())
        })
        .map(|(_, name)| format!("the environment variable {name}"))
        .or_else(|| file.map(|file| file.display().to_string()))
}

/// `KAGE__SECTION__KEY` to `section.key`.
fn env_key(name: &str) -> Result<String, ConfigError> {
    let invalid = || ConfigError::InvalidEnvKey(name.to_owned());
    let rest = name.strip_prefix(ENV_PREFIX).ok_or_else(invalid)?;
    let segments: Vec<String> = rest
        .split(ENV_SEPARATOR)
        .map(str::to_ascii_lowercase)
        .collect();
    if segments.len() < 2 || segments.iter().any(String::is_empty) {
        return Err(invalid());
    }
    Ok(segments.join("."))
}

fn read_secret_file(env: &'static str, path: &Path) -> Result<String, ConfigError> {
    let text =
        std::fs::read_to_string(path).map_err(|source| ConfigError::SecretFile { env, source })?;
    let text = text.strip_suffix('\n').unwrap_or(&text);
    let text = text.strip_suffix('\r').unwrap_or(text);
    Ok(text.to_owned())
}

/// The process environment as text pairs. Variables whose name or value is
/// not valid Unicode cannot be configuration and are skipped.
pub fn process_env() -> Vec<(String, String)> {
    std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use tempfile::TempDir;

    use super::{
        Config, ConfigError, ProviderChoice, ResolvedProvider, SECRETS, StaticProxy, process_env,
    };
    use crate::secret::REDACTED;
    use crate::urlnorm::TrailingSlash;

    const DB_URL: &str = "postgres://kage:db-pass-4f9a@db.internal:5432/kage";
    const TOKEN: &str = "sidecar-token-77c1";
    // 32 bytes as 64 hexadecimal characters.
    const MASTER: &str = "0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e";

    fn env(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    fn required() -> Vec<(String, String)> {
        env(&[
            ("KAGE__DATABASE__URL", DB_URL),
            ("KAGE__SIDECAR__TOKEN", TOKEN),
            ("KAGE__SECRETS__MASTER_KEY", MASTER),
        ])
    }

    fn with(extra: &[(&str, &str)]) -> Vec<(String, String)> {
        let mut all = required();
        all.extend(env(extra));
        all
    }

    fn write(dir: &TempDir, name: &str, text: &str) -> PathBuf {
        let path = dir.path().join(name);
        std::fs::write(&path, text).unwrap();
        path
    }

    fn invalid(result: Result<Config, ConfigError>) -> String {
        match result {
            Err(ConfigError::Invalid(message)) => message,
            other => panic!("expected an invalid configuration, got {other:?}"),
        }
    }

    #[test]
    fn the_sidecars_are_found_on_the_compose_network_by_default() {
        let sidecar = Config::load(None, required()).unwrap().sidecar;
        assert_eq!(sidecar.chromium_url, "http://browser-chromium:8090");
        assert_eq!(sidecar.firefox_url, "http://browser-firefox:8090");
        assert_eq!(sidecar.connect_timeout.get(), Duration::from_secs(5));
        // Longer than the longest attempt (spec §8.4: 300 s).
        assert_eq!(sidecar.timeout.get(), Duration::from_secs(330));
        assert_eq!(sidecar.connect_retries, 3);

        let changed = Config::load(
            None,
            with(&[
                ("KAGE__SIDECAR__CHROMIUM_URL", "http://10.0.0.7:9000"),
                ("KAGE__SIDECAR__TIMEOUT", "6m"),
                ("KAGE__SIDECAR__CONNECT_RETRIES", "0"),
                ("KAGE__ENGINES__CHROMIUM__BROWSER_MAJOR", "155"),
            ]),
        )
        .unwrap();
        assert_eq!(changed.sidecar.chromium_url, "http://10.0.0.7:9000");
        assert_eq!(changed.sidecar.timeout.get(), Duration::from_mins(6));
        assert_eq!(changed.sidecar.connect_retries, 0);
        assert_eq!(changed.engines.chromium.browser_major, Some(155));
    }

    /// The planner's review of L2: a configuration that raised
    /// `jobs.max_items` past 20 000 before `jobs.max_queued_items_per_key`
    /// existed still loads; unset, the bound is two jobs of that size.
    #[test]
    fn a_raised_largest_job_still_loads_after_the_key_limits_came() {
        let config = Config::load(None, required()).unwrap();
        assert_eq!(config.jobs.max_queued_items_per_key, None);
        assert_eq!(config.jobs.queued_items_per_key(), 20_000);

        let raised = Config::load(None, with(&[("KAGE__JOBS__MAX_ITEMS", "60000")])).unwrap();
        assert_eq!(raised.jobs.max_items, 60_000);
        assert_eq!(raised.jobs.queued_items_per_key(), 120_000);

        let set = Config::load(
            None,
            with(&[
                ("KAGE__JOBS__MAX_ITEMS", "60000"),
                ("KAGE__JOBS__MAX_QUEUED_ITEMS_PER_KEY", "70000"),
            ]),
        )
        .unwrap();
        assert_eq!(set.jobs.queued_items_per_key(), 70_000);
        // One that is set below the largest job is still refused.
        let message = invalid(Config::load(
            None,
            with(&[
                ("KAGE__JOBS__MAX_ITEMS", "60000"),
                ("KAGE__JOBS__MAX_QUEUED_ITEMS_PER_KEY", "20000"),
            ]),
        ));
        assert!(
            message.starts_with("jobs.max_queued_items_per_key"),
            "{message}"
        );
    }

    #[test]
    fn sidecar_settings_that_cannot_work_are_refused() {
        for (name, value, key) in [
            (
                "KAGE__SIDECAR__CHROMIUM_URL",
                "https://browser-chromium:8090",
                "sidecar.chromium_url",
            ),
            (
                "KAGE__SIDECAR__CHROMIUM_URL",
                "browser-chromium:8090",
                "sidecar.chromium_url",
            ),
            (
                "KAGE__SIDECAR__FIREFOX_URL",
                "http://browser-firefox:8090/v1",
                "sidecar.firefox_url",
            ),
            (
                "KAGE__SIDECAR__CONNECT_TIMEOUT",
                "0s",
                "sidecar.connect_timeout",
            ),
            ("KAGE__SIDECAR__TIMEOUT", "500ms", "sidecar.timeout"),
            (
                "KAGE__SIDECAR__CONNECT_RETRIES",
                "11",
                "sidecar.connect_retries",
            ),
        ] {
            let message = invalid(Config::load(None, with(&[(name, value)])));
            assert!(message.starts_with(key), "{name}={value}: {message}");
        }
    }

    /// F517: a proxy that never answers is told as the proxy's failure by the
    /// forwarder alone, so a client that gives up before it, or with it, is a
    /// configuration that cannot work.
    #[test]
    fn a_client_that_gives_up_before_the_forwarder_is_refused() {
        const CLIENT: &str = "KAGE__HTTP__CONNECT_TIMEOUT";
        const FORWARDER: &str = "KAGE__FORWARDER__CONNECT_TIMEOUT";

        let shipped = Config::load(None, required()).unwrap();
        assert!(shipped.http.connect_timeout.get() > shipped.forwarder.connect_timeout.get());
        // The forwarder's limit begins once the proxy took the connection,
        // which may take 5 s.
        assert!(
            shipped.http.connect_timeout.get()
                >= shipped.forwarder.connect_timeout.get() + Duration::from_secs(5)
        );
        assert!(shipped.http.timeout.get() > shipped.http.connect_timeout.get());

        for (client, forwarder) in [("15s", "20s"), ("20s", "20s"), ("25s", "1m")] {
            let message = invalid(Config::load(
                None,
                with(&[(CLIENT, client), (FORWARDER, forwarder)]),
            ));
            assert_eq!(
                message,
                format!(
                    "http.connect_timeout ({client}) must be longer than \
                     forwarder.connect_timeout ({forwarder}): otherwise a proxy that does \
                     not answer counts as the site's failure"
                )
            );
        }
        for (client, forwarder) in [("21s", "20s"), ("8s", "3s")] {
            let set = with(&[(CLIENT, client), (FORWARDER, forwarder)]);
            assert!(Config::load(None, set).is_ok(), "{client}, {forwarder}");
        }
    }

    #[test]
    fn defaults_apply_with_only_the_required_secrets() {
        let config = Config::load(None, required()).unwrap();

        assert_eq!(config.server.bind.to_string(), "127.0.0.1:8080");
        assert_eq!(config.server.healthcheck_addr.to_string(), "127.0.0.1:8080");
        assert_eq!(config.database.url.expose(), DB_URL);
        assert_eq!(config.database.max_connections, 10);
        assert_eq!(
            config.database.connect_timeout.get(),
            Duration::from_secs(10)
        );
        assert_eq!(config.sidecar.token.expose(), TOKEN);
        assert_eq!(config.secrets.master_key.expose(), MASTER);
        assert_eq!(
            config.secrets.master_key_bytes(),
            Some([0x0b, 0x3e].repeat(16).try_into().unwrap())
        );
        assert!(config.webshare.api_key.is_none());
        assert!(config.reputation.abuseipdb_key.is_none());
        assert!(config.proxies.static_list.is_none());
        assert_eq!(config.proxies.provider, ProviderChoice::Auto);
        assert_eq!(config.proxy_provider(), ResolvedProvider::None);
        assert_eq!(config.policies.dir, Path::new("policies"));
        assert!(config.policies.hot_reload);
        assert_eq!(config.artifacts.dir, Path::new("artifacts"));
        assert_eq!(config.artifacts.retention_days, 14);
        assert_eq!(config.artifacts.retention(), Duration::from_hours(14 * 24));
        assert_eq!(config.artifacts.gzip_min_bytes, 1024);
        assert_eq!(
            config.artifacts.sweep_interval.get(),
            Duration::from_hours(1)
        );
        assert!(!config.security.allow_ip_targets);
        assert_eq!(config.urls.trailing_slash, TrailingSlash::Keep);
    }

    #[test]
    fn the_file_overrides_defaults_and_the_environment_overrides_the_file() {
        let dir = TempDir::new().unwrap();
        let file = write(
            &dir,
            "kage.yaml",
            "
server:
  bind: 127.0.0.1:9000
database:
  max_connections: 4
artifacts:
  retention_days: 30
  dir: /var/lib/kage/artifacts
security:
  allow_ip_targets: true
urls:
  trailing_slash: strip
  tracking_params: [utm_*, sessionid]
",
        );

        let config = Config::load(
            Some(&file),
            with(&[
                ("KAGE__SERVER__BIND", "0.0.0.0:7000"),
                ("KAGE__ARTIFACTS__RETENTION_DAYS", "7"),
                ("KAGE__POLICIES__HOT_RELOAD", "false"),
                ("KAGE__DATABASE__CONNECT_TIMEOUT", "3s"),
            ]),
        )
        .unwrap();

        // Environment over file.
        assert_eq!(config.server.bind.to_string(), "0.0.0.0:7000");
        assert_eq!(config.artifacts.retention_days, 7);
        // File over defaults.
        assert_eq!(config.database.max_connections, 4);
        assert_eq!(config.artifacts.dir, Path::new("/var/lib/kage/artifacts"));
        assert!(config.security.allow_ip_targets);
        assert_eq!(config.urls.trailing_slash, TrailingSlash::Strip);
        assert_eq!(config.urls.tracking_params, ["utm_*", "sessionid"]);
        // Environment over defaults, with typed values.
        assert!(!config.policies.hot_reload);
        assert_eq!(
            config.database.connect_timeout.get(),
            Duration::from_secs(3)
        );
        // Untouched keys keep their defaults.
        assert_eq!(config.server.healthcheck_addr.to_string(), "127.0.0.1:8080");
    }

    #[test]
    fn unrelated_environment_variables_are_ignored() {
        let config = Config::load(
            None,
            with(&[
                ("PATH", "/usr/bin"),
                ("KAGE_POSTGRES_PASSWORD", "single-underscore"),
                ("KAGE_LIVE", "1"),
                ("NOT_KAGE__SERVER__BIND", "1.2.3.4:1"),
            ]),
        )
        .unwrap();

        assert_eq!(config.server.bind.to_string(), "127.0.0.1:8080");
    }

    #[test]
    fn optional_secrets_are_read_when_present() {
        let config = Config::load(
            None,
            with(&[
                ("KAGE__WEBSHARE__API_KEY", "ws-key-51aa"),
                ("KAGE__REPUTATION__ABUSEIPDB_KEY", "abuse-key-93bd"),
            ]),
        )
        .unwrap();

        assert_eq!(config.webshare.api_key.unwrap().expose(), "ws-key-51aa");
        assert_eq!(
            config.reputation.abuseipdb_key.unwrap().expose(),
            "abuse-key-93bd"
        );
    }

    #[test]
    fn secrets_keep_their_exact_text_whatever_they_look_like() {
        // Each of these would be read as a number, a boolean or a list by
        // the type guessing that other environment values go through.
        for token in [
            "123456",
            "1e5",
            "true",
            "0x1f",
            "[a,b]",
            "12e45678",
            "  padded  ",
            "null",
        ] {
            let config = Config::load(
                None,
                with(&[
                    ("KAGE__SIDECAR__TOKEN", token),
                    ("KAGE__WEBSHARE__API_KEY", token),
                ]),
            )
            .unwrap();
            assert_eq!(config.sidecar.token.expose(), token);
            assert_eq!(config.webshare.api_key.unwrap().expose(), token);
        }
        // A master key of 64 digits is text too, not a number.
        let digits = "12".repeat(32);
        let config = Config::load(
            None,
            with(&[("KAGE__SECRETS__MASTER_KEY", digits.as_str())]),
        )
        .unwrap();
        assert_eq!(config.secrets.master_key.expose(), digits);
        assert_eq!(config.secrets.master_key_bytes(), Some([0x12; 32]));
    }

    #[test]
    fn the_master_key_must_be_32_bytes_of_hex_and_is_never_echoed() {
        let bad_keys = [
            "master-key-0b3e".to_owned(),
            // 63 and 65 characters.
            "a".repeat(63),
            "a".repeat(65),
            // The right length with a character that is not hexadecimal.
            format!("{}g", "a".repeat(63)),
            format!("+{}", "a".repeat(63)),
            format!("{}é", "a".repeat(62)),
        ];
        for bad in &bad_keys {
            let message = invalid(Config::load(
                None,
                with(&[("KAGE__SECRETS__MASTER_KEY", bad.as_str())]),
            ));

            assert!(message.contains("secrets.master_key"), "{message}");
            assert!(message.contains("64 hexadecimal"), "{message}");
            assert!(!message.contains(bad.as_str()), "{message}");
        }

        let upper = "AB".repeat(32);
        let config =
            Config::load(None, with(&[("KAGE__SECRETS__MASTER_KEY", upper.as_str())])).unwrap();
        assert_eq!(config.secrets.master_key_bytes(), Some([0xab; 32]));
    }

    #[test]
    fn the_provider_follows_the_secrets_unless_it_is_named() {
        let provider = |extra: &[(&str, &str)]| {
            Config::load(None, with(extra)).map(|config| config.proxy_provider())
        };
        let key = ("KAGE__WEBSHARE__API_KEY", "ws-key-51aa");
        let list = (
            "KAGE__PROXIES__STATIC_LIST",
            "198.51.100.10:8080:user:pass-77aa",
        );

        // auto
        assert_eq!(provider(&[]).unwrap(), ResolvedProvider::None);
        assert_eq!(provider(&[key]).unwrap(), ResolvedProvider::Webshare);
        assert_eq!(provider(&[list]).unwrap(), ResolvedProvider::Static);
        assert_eq!(provider(&[key, list]).unwrap(), ResolvedProvider::Webshare);
        let sources = (
            "KAGE__LIST_URL__SOURCES",
            "sources: [{name: a, url: 'https://vendor.example/hidden'}]",
        );
        assert_eq!(provider(&[sources]).unwrap(), ResolvedProvider::ListUrl);
        assert_eq!(
            provider(&[sources, list]).unwrap(),
            ResolvedProvider::Static
        );
        assert_eq!(
            provider(&[sources, list, ("KAGE__PROXIES__PROVIDER", "list_url")]).unwrap(),
            ResolvedProvider::ListUrl
        );
        assert!(matches!(
            provider(&[list, ("KAGE__PROXIES__PROVIDER", "list_url")]),
            Err(ConfigError::MissingSecrets(names)) if names == ["KAGE__LIST_URL__SOURCES"]
        ));
        // Where the lists are is a secret: never printed, never in a file's
        // or a check's message.
        let shown = Config::load(None, with(&[sources])).unwrap().redacted();
        assert_eq!(shown["list_url"]["sources"], "[redacted]");
        let refused = invalid(Config::load(
            None,
            with(&[(
                "KAGE__LIST_URL__SOURCES",
                "sources: [{url: 'https://hidden'}]",
            )]),
        ));
        assert!(refused.contains("list_url.sources"), "{refused}");
        assert!(!refused.contains("hidden"), "{refused}");
        // named
        let choose = |choice: &'static str| ("KAGE__PROXIES__PROVIDER", choice);
        assert_eq!(
            provider(&[choose("static"), key, list]).unwrap(),
            ResolvedProvider::Static
        );
        assert_eq!(
            provider(&[choose("none"), key, list]).unwrap(),
            ResolvedProvider::None
        );
        assert_eq!(
            provider(&[choose("webshare"), key]).unwrap(),
            ResolvedProvider::Webshare
        );
        // A named provider without its secret is a missing secret.
        assert!(matches!(
            provider(&[choose("webshare"), list]),
            Err(ConfigError::MissingSecrets(names)) if names == ["KAGE__WEBSHARE__API_KEY"]
        ));
        assert!(matches!(
            provider(&[choose("static"), key]),
            Err(ConfigError::MissingSecrets(names)) if names == ["KAGE__PROXIES__STATIC_LIST"]
        ));
        assert!(invalid(Config::load(None, with(&[choose("rotating")]))).contains("provider"));
    }

    /// F508: a file that was named is a declared list, whatever is in it.
    #[test]
    fn a_list_file_without_an_entry_is_a_declared_list() {
        let dir = TempDir::new().unwrap();
        for text in ["", "\n", " \n\n", "# none yet\n"] {
            let file = write(&dir, "proxies.txt", text);
            let named = ("KAGE__PROXIES__STATIC_LIST_FILE", file.to_str().unwrap());
            let sources = (
                "KAGE__LIST_URL__SOURCES",
                "sources: [{name: a, url: 'https://vendor.example/hidden'}]",
            );
            for extra in [
                vec![named],
                vec![named, ("KAGE__PROXIES__STATIC_LIST", "")],
                vec![named, ("KAGE__PROXIES__PROVIDER", "static")],
                vec![named, sources],
            ] {
                let config = Config::load(None, with(&extra)).unwrap();

                assert_eq!(
                    config.proxy_provider(),
                    ResolvedProvider::Static,
                    "{text:?}"
                );
                assert_eq!(
                    config.proxies.static_list_file.as_deref(),
                    Some(file.as_path())
                );
                let list = config.proxies.static_list.as_ref().unwrap();
                assert_eq!(StaticProxy::parse_list(list.expose()).unwrap().len(), 0);
            }
        }

        // An empty variable is not set, as compose passes it, and an empty
        // file of another secret is no value.
        let unset = Config::load(None, with(&[("KAGE__PROXIES__STATIC_LIST", "")])).unwrap();
        assert_eq!(unset.proxy_provider(), ResolvedProvider::None);
        let empty = write(&dir, "key.txt", "\n");
        let no_key = Config::load(
            None,
            with(&[("KAGE__WEBSHARE__API_KEY_FILE", empty.to_str().unwrap())]),
        )
        .unwrap();
        assert_eq!(no_key.proxy_provider(), ResolvedProvider::None);
    }

    #[test]
    fn the_static_list_is_a_secret_from_the_environment_or_a_file() {
        let dir = TempDir::new().unwrap();
        let list = "198.51.100.10:8080:user-a:pass-77aa\n198.51.100.11:8080:user-a:pass-77aa:DE\n";
        let file = write(&dir, "proxies.txt", list);

        for extra in [
            [("KAGE__PROXIES__STATIC_LIST", list)],
            [("KAGE__PROXIES__STATIC_LIST_FILE", file.to_str().unwrap())],
        ] {
            let config = Config::load(None, with(&extra)).unwrap();

            let parsed =
                StaticProxy::parse_list(config.proxies.static_list.as_ref().unwrap().expose())
                    .unwrap();
            assert_eq!(parsed.len(), 2);
            assert_eq!(parsed[1].country.unwrap().as_str(), "DE");
            let printed = format!("{config:?}{}", config.redacted());
            assert!(!printed.contains("pass-77aa"), "{printed}");
            assert!(!printed.contains("user-a"), "{printed}");
            assert_eq!(config.redacted()["proxies"]["static_list"], REDACTED);
        }
        // The file is kept, to be read again at every sync; nothing of it
        // is printed but its path.
        let from_file = Config::load(
            None,
            with(&[("KAGE__PROXIES__STATIC_LIST_FILE", file.to_str().unwrap())]),
        )
        .unwrap();
        assert_eq!(
            from_file.proxies.static_list_file.as_deref(),
            Some(file.as_path())
        );
        assert!(
            from_file.redacted()["proxies"]
                .get("static_list_file")
                .is_none()
        );
        let from_env = Config::load(None, with(&[("KAGE__PROXIES__STATIC_LIST", list)])).unwrap();
        assert_eq!(from_env.proxies.static_list_file, None);

        // Compose passes an empty variable when the operator named no
        // file: that is no list, in either form, and no clash with the
        // other.
        let unset = Config::load(None, with(&[("KAGE__PROXIES__STATIC_LIST_FILE", "")])).unwrap();
        assert!(unset.proxies.static_list.is_none());
        assert_eq!(unset.proxies.static_list_file, None);
        let both = Config::load(
            None,
            with(&[
                ("KAGE__PROXIES__STATIC_LIST", list),
                ("KAGE__PROXIES__STATIC_LIST_FILE", ""),
            ]),
        )
        .unwrap();
        assert!(both.proxies.static_list.is_some());

        // A malformed list fails the load without being quoted.
        let message = invalid(Config::load(
            None,
            with(&[("KAGE__PROXIES__STATIC_LIST", "198.51.100.10:8080:pass-77aa")]),
        ));
        assert!(message.contains("static proxy list: line 1"), "{message}");
        assert!(!message.contains("pass-77aa"), "{message}");
    }

    #[test]
    fn nested_pool_keys_are_set_from_the_file_and_the_environment() {
        let dir = TempDir::new().unwrap();
        let file = write(
            &dir,
            "kage.yaml",
            "
webshare:
  plan_id: 4242
  requests_per_minute: 60
proxies:
  replacements_per_month: 2
  replace_after: 12h
  health:
    interval: 10m
    confirm_url: null
    geo_url: https://geo.example.net/json
reputation:
  bad_score: 90
",
        );

        let config = Config::load(
            Some(&file),
            with(&[
                ("KAGE__PROXIES__HEALTH__INTERVAL", "7m"),
                ("KAGE__PROXIES__HEALTH__MAX_CONCURRENT", "1"),
                ("KAGE__PROXIES__BACKOFF_CYCLES", "4"),
                ("KAGE__WEBSHARE__BASE_URL", "http://127.0.0.1:9/api/"),
            ]),
        )
        .unwrap();

        assert_eq!(config.webshare.plan_id, Some(4242));
        assert_eq!(config.webshare.requests_per_minute, 60);
        assert_eq!(config.webshare.base_url, "http://127.0.0.1:9/api/");
        assert_eq!(config.proxies.replacements_per_month, 2);
        assert_eq!(config.proxies.replace_after.get(), Duration::from_hours(12));
        assert_eq!(config.proxies.backoff_cycles, 4);
        // Environment over file, at the third level too.
        assert_eq!(config.proxies.health.interval.get(), Duration::from_mins(7));
        assert_eq!(config.proxies.health.max_concurrent, 1);
        assert_eq!(config.proxies.health.confirm_url, None);
        assert_eq!(
            config.proxies.health.geo_url.as_deref(),
            Some("https://geo.example.net/json")
        );
        assert_eq!(config.reputation.bad_score, 90);

        assert!(
            invalid(Config::load(
                None,
                with(&[("KAGE__PROXIES__HEALTH__INTERVALL", "7m")])
            ))
            .contains("intervall")
        );
        assert!(
            invalid(Config::load(
                None,
                with(&[("KAGE__WEBSHARE__REQUESTS_PER_MINUTE", "240")])
            ))
            .contains("below Webshare's limit of 240")
        );
    }

    #[test]
    fn secrets_can_come_from_files() {
        let dir = TempDir::new().unwrap();
        let url_file = write(&dir, "database_url", &format!("{DB_URL}\n"));
        let token_file = write(&dir, "sidecar_token", &format!("{TOKEN}\r\n"));
        let key_file = write(&dir, "master_key", MASTER);

        let config = Config::load(
            None,
            env(&[
                ("KAGE__DATABASE__URL_FILE", url_file.to_str().unwrap()),
                ("KAGE__SIDECAR__TOKEN_FILE", token_file.to_str().unwrap()),
                ("KAGE__SECRETS__MASTER_KEY_FILE", key_file.to_str().unwrap()),
            ]),
        )
        .unwrap();

        assert_eq!(config.database.url.expose(), DB_URL);
        assert_eq!(config.sidecar.token.expose(), TOKEN);
        assert_eq!(config.secrets.master_key.expose(), MASTER);
    }

    #[test]
    fn a_secret_set_twice_is_a_conflict() {
        let dir = TempDir::new().unwrap();
        let token_file = write(&dir, "sidecar_token", TOKEN);

        let error = Config::load(
            None,
            with(&[("KAGE__SIDECAR__TOKEN_FILE", token_file.to_str().unwrap())]),
        )
        .unwrap_err();

        assert!(matches!(
            error,
            ConfigError::SecretConflict {
                env: "KAGE__SIDECAR__TOKEN"
            }
        ));
        assert_eq!(
            error.to_string(),
            "KAGE__SIDECAR__TOKEN and KAGE__SIDECAR__TOKEN_FILE are both set; set only one"
        );
    }

    #[test]
    fn an_unreadable_secret_file_names_the_variable_and_never_the_path() {
        // F511: what stands there may be the secret, written into the wrong
        // variable.
        for (name, value) in [
            ("KAGE__WEBSHARE__API_KEY_FILE", "hunter2"),
            ("KAGE__REPUTATION__ABUSEIPDB_KEY_FILE", "hunter2"),
            (
                "KAGE__LIST_URL__SOURCES_FILE",
                "https://vendor.example/hunter2",
            ),
            (
                "KAGE__PROXIES__STATIC_LIST_FILE",
                "198.51.100.10:8080:u:hunter2",
            ),
        ] {
            let error = Config::load(None, with(&[(name, value)])).unwrap_err();
            assert!(
                matches!(&error, ConfigError::SecretFile { env, .. } if name.starts_with(env)),
                "{name}: {error:?}"
            );
            let said = error.to_string();
            let start = format!("{name} names a file that cannot be read: ");
            assert!(said.starts_with(&start), "{said}");
            for said in [said, format!("{error:?}")] {
                assert!(!said.contains("hunter2"), "{said}");
            }
        }
    }

    #[test]
    fn a_variable_below_a_section_that_is_gone_is_named() {
        // F677: the refusal named no variable, and the file where there was
        // one, though the file had no such section.
        let gone = [("KAGE__ROBOTS__TTL", "1d"), ("KAGE__ROBOTS__AGENTS", "a")];
        let dir = TempDir::new().unwrap();
        let file = write(&dir, "kage.yaml", "server:\n  bind: 127.0.0.1:9100\n");
        for file in [None, Some(file.as_path())] {
            let said = invalid(Config::load(file, with(&gone[..1])));
            assert!(said.starts_with("robots: unknown key"), "{said}");
            let from = " (from the environment variable KAGE__ROBOTS__TTL)";
            assert!(said.ends_with(from), "{said}");
            let said = invalid(Config::load(file, with(&gone)));
            assert!(said.ends_with("KAGE__ROBOTS__AGENTS)"), "{said}");
        }
        // What the file holds too is the file's.
        let file = write(&dir, "old.yaml", "robots:\n  ttl: 1d\n");
        let said = invalid(Config::load(Some(&file), with(&gone)));
        let from = format!(" (from {})", file.display());
        assert!(said.ends_with(&from), "{said}");
    }

    #[test]
    fn missing_required_secrets_are_all_listed() {
        let error = Config::load(None, env(&[("KAGE__SIDECAR__TOKEN", TOKEN)])).unwrap_err();

        match &error {
            ConfigError::MissingSecrets(names) => {
                assert_eq!(names, &["KAGE__DATABASE__URL", "KAGE__SECRETS__MASTER_KEY"]);
            }
            other => panic!("expected missing secrets, got {other:?}"),
        }
        assert_eq!(
            error.to_string(),
            "missing required secret(s): KAGE__DATABASE__URL, KAGE__SECRETS__MASTER_KEY"
        );

        let all_missing = Config::load(None, Vec::new()).unwrap_err();
        assert!(matches!(all_missing, ConfigError::MissingSecrets(names) if names.len() == 3));
    }

    #[test]
    fn an_empty_secret_counts_as_missing() {
        let dir = TempDir::new().unwrap();
        let empty = write(&dir, "empty", "\n");

        let error = Config::load(
            None,
            env(&[
                ("KAGE__DATABASE__URL", DB_URL),
                ("KAGE__SIDECAR__TOKEN", ""),
                ("KAGE__SECRETS__MASTER_KEY_FILE", empty.to_str().unwrap()),
            ]),
        )
        .unwrap_err();

        assert!(matches!(
            error,
            ConfigError::MissingSecrets(names) if names == ["KAGE__SIDECAR__TOKEN", "KAGE__SECRETS__MASTER_KEY"]
        ));
    }

    #[test]
    fn an_empty_variable_does_not_clash_with_its_file() {
        let dir = TempDir::new().unwrap();
        let key_file = write(&dir, "webshare_key", "from-the-file\n");

        let config = Config::load(
            None,
            with(&[
                ("KAGE__WEBSHARE__API_KEY", ""),
                ("KAGE__WEBSHARE__API_KEY_FILE", key_file.to_str().unwrap()),
                ("KAGE__REPUTATION__ABUSEIPDB_KEY", ""),
            ]),
        )
        .unwrap();

        assert!(config.reputation.abuseipdb_key.is_none());
        assert_eq!(config.webshare.api_key.unwrap().expose(), "from-the-file");
    }

    #[test]
    fn every_secret_is_refused_in_the_configuration_file() {
        let dir = TempDir::new().unwrap();
        for secret in SECRETS {
            let (section, key) = secret.key.split_once('.').unwrap();
            let file = write(
                &dir,
                "kage.yaml",
                &format!("{section}:\n  {key}: leaked-in-file\n"),
            );

            let error = Config::load(Some(&file), required()).unwrap_err();

            assert!(
                matches!(&error, ConfigError::SecretInFile { key, .. } if *key == secret.key),
                "{}: {error:?}",
                secret.key
            );
            let message = error.to_string();
            assert!(message.contains(secret.env), "{message}");
            assert!(!message.contains("leaked-in-file"), "{message}");
        }
    }

    #[test]
    fn a_missing_configuration_file_is_a_read_error() {
        let error =
            Config::load(Some(Path::new("/nonexistent/kage.yaml")), required()).unwrap_err();

        assert!(matches!(error, ConfigError::Read { .. }));
        assert!(error.to_string().contains("/nonexistent/kage.yaml"));
    }

    #[test]
    fn unknown_keys_and_wrong_types_are_rejected() {
        let dir = TempDir::new().unwrap();

        let typo = write(&dir, "typo.yaml", "server:\n  bnid: 127.0.0.1:1\n");
        assert!(invalid(Config::load(Some(&typo), required())).contains("bnid"));

        let section = write(&dir, "section.yaml", "sever:\n  bind: 127.0.0.1:1\n");
        assert!(invalid(Config::load(Some(&section), required())).contains("sever"));

        assert!(invalid(Config::load(None, with(&[("KAGE__SERVER__BNID", "x")]))).contains("bnid"));
        assert!(
            invalid(Config::load(
                None,
                with(&[("KAGE__DATABASE__MAX_CONNECTIONS", "many")])
            ))
            .contains("max_connections")
        );
        assert!(
            invalid(Config::load(
                None,
                with(&[("KAGE__SERVER__BIND", "not-an-address")])
            ))
            .contains("bind")
        );
        assert!(
            invalid(Config::load(
                None,
                with(&[("KAGE__URLS__TRAILING_SLASH", "sometimes")])
            ))
            .contains("trailing_slash")
        );

        // A key said twice is an error that says where (F45), and text that
        // YAML reads as a number names its key and says to quote it.
        let twice = write(
            &dir,
            "twice.yaml",
            "server:\n  bind: 127.0.0.1:1\n  bind: 127.0.0.1:2\n",
        );
        assert!(invalid(Config::load(Some(&twice), required())).contains("line 3"));
        let numeric = write(&dir, "numeric.yaml", "forwarder:\n  advertise: 0123\n");
        let said = invalid(Config::load(Some(&numeric), required()));
        assert!(
            said.contains("forwarder.advertise") && said.contains("in quotes"),
            "{said}"
        );

        let broken = write(&dir, "broken.yaml", "server: [");
        assert!(matches!(
            Config::load(Some(&broken), required()),
            Err(ConfigError::Invalid(_))
        ));
    }

    #[test]
    fn malformed_environment_keys_are_rejected() {
        for name in [
            "KAGE__",
            "KAGE__SERVER",
            "KAGE__SERVER__",
            "KAGE____BIND",
            "KAGE__SERVER____BIND",
        ] {
            let error = Config::load(None, with(&[(name, "x")])).unwrap_err();
            assert!(
                matches!(&error, ConfigError::InvalidEnvKey(found) if found == name),
                "{name}: {error:?}"
            );
        }
    }

    #[test]
    fn out_of_range_values_are_rejected() {
        let cases = [
            ("KAGE__DATABASE__MAX_CONNECTIONS", "0", "max_connections"),
            ("KAGE__DATABASE__CONNECT_TIMEOUT", "0s", "connect_timeout"),
            ("KAGE__ARTIFACTS__RETENTION_DAYS", "0", "retention_days"),
            (
                "KAGE__SERVER__AUDIT_RETENTION_DAYS",
                "0",
                "audit_retention_days",
            ),
            ("KAGE__ARTIFACTS__SWEEP_INTERVAL", "10ms", "sweep_interval"),
            ("KAGE__POLICIES__DIR", "\"\"", "policies.dir"),
            ("KAGE__ARTIFACTS__DIR", "\"\"", "artifacts.dir"),
        ];
        for (name, value, needle) in cases {
            let message = invalid(Config::load(None, with(&[(name, value)])));
            assert!(message.contains(needle), "{name}: {message}");
        }
    }

    #[test]
    fn the_database_url_must_be_a_postgres_url_and_is_never_echoed() {
        let message = invalid(Config::load(
            None,
            env(&[
                ("KAGE__DATABASE__URL", "mysql://root:hunter2@db/kage"),
                ("KAGE__SIDECAR__TOKEN", TOKEN),
                ("KAGE__SECRETS__MASTER_KEY", MASTER),
            ]),
        ));

        assert!(message.contains("postgres://"));
        assert!(!message.contains("hunter2"));

        let alternative = Config::load(
            None,
            env(&[
                ("KAGE__DATABASE__URL", "postgresql://kage@db/kage"),
                ("KAGE__SIDECAR__TOKEN", TOKEN),
                ("KAGE__SECRETS__MASTER_KEY", MASTER),
            ]),
        );
        assert!(alternative.is_ok());
    }

    #[test]
    fn the_effective_configuration_prints_with_every_secret_redacted() {
        let config = Config::load(
            None,
            with(&[
                ("KAGE__WEBSHARE__API_KEY", "ws-key-51aa"),
                ("KAGE__REPUTATION__ABUSEIPDB_KEY", "abuse-key-93bd"),
                (
                    "KAGE__PROXIES__STATIC_LIST",
                    "198.51.100.10:8080:user-c41d:pass-77aa",
                ),
                (
                    "KAGE__LIST_URL__SOURCES",
                    "sources: [{name: a, url: 'https://list-e2b0.example/token-e2b0'}]",
                ),
            ]),
        )
        .unwrap();
        let secrets = [
            DB_URL,
            "db-pass-4f9a",
            TOKEN,
            MASTER,
            "ws-key-51aa",
            "abuse-key-93bd",
            "user-c41d",
            "pass-77aa",
            "e2b0",
        ];

        let redacted = config.redacted();
        let printed = serde_json::to_string_pretty(&redacted).unwrap();
        let debugged = format!("{config:?}");

        for secret in secrets {
            assert!(
                !printed.contains(secret),
                "serialized output leaks {secret}"
            );
            assert!(!debugged.contains(secret), "Debug output leaks {secret}");
        }
        for spec in SECRETS {
            let (section, key) = spec.key.split_once('.').unwrap();
            assert_eq!(redacted[section][key], REDACTED, "{}", spec.key);
        }
        // Everything that is not a secret is shown.
        assert_eq!(redacted["server"]["bind"], "127.0.0.1:8080");
        assert_eq!(redacted["database"]["max_connections"], 10);
        assert_eq!(redacted["database"]["connect_timeout"], "10s");
        assert_eq!(redacted["artifacts"]["retention_days"], 14);
        assert_eq!(redacted["policies"]["dir"], "policies");
        assert_eq!(redacted["security"]["allow_ip_targets"], false);
        assert_eq!(redacted["urls"]["trailing_slash"], "keep");
    }

    #[test]
    fn unset_optional_secrets_print_as_null() {
        let redacted = Config::load(None, required()).unwrap().redacted();

        assert!(redacted["webshare"]["api_key"].is_null());
        assert!(redacted["reputation"]["abuseipdb_key"].is_null());
        assert!(redacted["proxies"]["static_list"].is_null());
        assert!(redacted["list_url"]["sources"].is_null());
    }

    #[test]
    fn the_secret_table_matches_the_spec() {
        let names: Vec<&str> = SECRETS.iter().map(|spec| spec.env).collect();
        assert_eq!(
            names,
            [
                "KAGE__DATABASE__URL",
                "KAGE__SIDECAR__TOKEN",
                "KAGE__SECRETS__MASTER_KEY",
                "KAGE__WEBSHARE__API_KEY",
                "KAGE__REPUTATION__ABUSEIPDB_KEY",
                // Added in M2 for the static provider.
                "KAGE__PROXIES__STATIC_LIST",
                // F70: where proxy lists are served.
                "KAGE__LIST_URL__SOURCES",
            ]
        );
        for spec in SECRETS {
            let derived = format!("KAGE__{}", spec.key.replace('.', "__").to_ascii_uppercase());
            assert_eq!(spec.env, derived);
        }
    }

    /// `deploy/kage.example.yaml` documents every key at its default, so
    /// loading it must give exactly the built-in defaults.
    #[test]
    fn the_example_file_lists_every_key_at_its_default() {
        let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/kage.example.yaml");

        let from_example = Config::load(Some(&example), required()).unwrap();
        let defaults = Config::load(None, required()).unwrap();

        assert_eq!(from_example.redacted(), defaults.redacted());
        // Every non-secret key is spelled out in the file.
        let text = std::fs::read_to_string(&example).unwrap();
        let documented: serde_json::Value = crate::yaml::from_str(&text).unwrap();
        let mut effective = defaults.redacted();
        for spec in SECRETS {
            let (section, key) = spec.key.split_once('.').unwrap();
            effective[section].as_object_mut().unwrap().remove(key);
        }
        effective
            .as_object_mut()
            .unwrap()
            .retain(|_, section| section.as_object().is_some_and(|keys| !keys.is_empty()));
        assert_eq!(documented, effective);
    }

    #[test]
    fn the_process_environment_is_readable() {
        // PATH exists in every environment the tests run in.
        assert!(process_env().iter().any(|(name, _)| name == "PATH"));
    }
}
