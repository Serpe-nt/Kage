//! `kage config check`: validates the configuration and the policy files,
//! then prints the effective configuration with every secret redacted
//! (spec §17).

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::Context;
use kage_core::config::{Config, EgressMode, ResolvedProvider, StaticProxy};
use kage_core::policy::PolicySet;

/// File used when `--config` is not given and it exists in the working
/// directory.
pub(crate) const DEFAULT_CONFIG_FILE: &str = "kage.yaml";

/// The configuration file to read: the one named on the command line, else
/// `kage.yaml` in the working directory when there is one, else none
/// (environment variables only).
pub(crate) fn config_file(explicit: Option<PathBuf>) -> Option<PathBuf> {
    explicit.or_else(|| {
        let default = PathBuf::from(DEFAULT_CONFIG_FILE);
        default.is_file().then_some(default)
    })
}

/// Loads the configuration from `file` and `env`.
pub(crate) fn load(
    file: Option<&Path>,
    env: impl IntoIterator<Item = (String, String)>,
) -> anyhow::Result<Config> {
    Config::load(file, env).context("configuration is invalid")
}

/// Checks what only the crates that use a setting can judge: whether this
/// build has the probe's emulation profile and one for each engine's
/// configured browser major, and whether the certificate files can be read.
/// `kage serve` asks it at its start as well, so that it does not start with
/// what `kage config check` refuses (F678).
pub(crate) fn fits_this_build(config: &Config) -> anyhow::Result<()> {
    kage_proxy::check_config(config)
        .and_then(|()| kage_http::check_config(config))
        .map_err(|problem| anyhow::anyhow!(problem))
        .context("configuration is invalid")
}

/// Validates the configuration, the policy directory it names and the
/// proxy pool's settings, then writes one JSON document to `out`: the
/// effective configuration, secrets redacted, a summary of the policies,
/// which proxy provider is in force, and where requests leave from with
/// what deserves a second look (`egress.warnings`). A configuration that
/// would use the pool and the host's own address for one site by turns is
/// refused before (spec §25).
pub(crate) fn check(
    file: Option<&Path>,
    env: impl IntoIterator<Item = (String, String)>,
    out: &mut impl Write,
) -> anyhow::Result<()> {
    let config = load(file, env)?;
    let policies = PolicySet::load(&config.policies.dir).context("policies are invalid")?;
    policies
        .check_cache_bound(&config.policies.dir, config.cache.max_ttl.get())
        .context("policies are invalid")?;
    fits_this_build(&config)?;
    let static_proxies = match &config.proxies.static_list {
        Some(list) => StaticProxy::parse_list(list.expose())
            .context("configuration is invalid")?
            .len(),
        None => 0,
    };

    let report = serde_json::json!({
        "config_file": file,
        "config": config.redacted(),
        "policies": {
            "dir": config.policies.dir,
            "domains": policies.domains.domains().len(),
            "pacing_profiles": policies.pacing.names().collect::<Vec<_>>(),
            "signature_rules": policies.signatures.rules().len(),
            "signature_hints": policies.signatures.hint_count(),
            // The consent platforms recognised; 0 without the file (F89).
            "consent_platforms": policies.consent.platforms.len(),
        },
        "proxies": proxies(&config, static_proxies),
        // What the http path can present as in this build.
        "http": kage_http::describe(&config),
        // What the persona manager will do by itself.
        "personas": kage_persona::describe(&config),
        // The scheduler's caps, the bandwidth budget and the forwarder.
        "scheduler": kage_scheduler::describe(&config),
        // Where requests leave from (spec §25).
        "egress": egress(&config),
    });
    serde_json::to_writer_pretty(&mut *out, &report).context("cannot write the report")?;
    writeln!(out).context("cannot write the report")?;
    Ok(())
}

/// The pool's provider and what it can do, the endpoints the health
/// checks read, and what deserves a second look (spec §7, ADR 0013).
fn proxies(config: &Config, static_proxies: usize) -> serde_json::Value {
    let provider = config.proxy_provider();
    let capabilities = kage_proxy::capabilities_of(provider);
    let plain_exits = kage_proxy::plain_exit_entries(config);
    let mut warnings: Vec<String> = Vec::new();
    if !plain_exits.is_empty() {
        warnings.push(format!(
            "{} entr{} of the declared proxy list name no country: they get no persona and serve \
             as plain exits (level 0) only: {}",
            plain_exits.len(),
            if plain_exits.len() == 1 { "y" } else { "ies" },
            plain_exits.join(", ")
        ));
    }
    if kage_proxy::declared_list_is_empty(config) {
        warnings.push(
            "the declared proxy list names no proxy: none is added, and none the pool has is \
             retired on its word; a list in a file is read again at every sync"
                .to_owned(),
        );
    }
    // By name: where a list is served is a secret.
    let sources = kage_proxy::list_sources(config);
    let undeclared: Vec<&str> = sources
        .iter()
        .filter(|source| source.country.is_none())
        .map(|source| source.name.as_str())
        .collect();
    if !undeclared.is_empty() {
        warnings.push(format!(
            "list_url.sources without a country: {}; their proxies get no persona and serve as \
             plain exits (level 0) only",
            undeclared.join(", ")
        ));
    }
    let endpoints = kage_proxy::health::Endpoints::from_config(config);
    if config.egress.mode == EgressMode::Direct {
        warnings.push(
            "egress.mode is direct: proxies.health.echo_url, confirm_url, interval, jitter, \
             max_concurrent, startup_spread, host_ip_refresh and profile are unused (the pool is \
             not probed); host_ip_url, geo_url and geo_interval place the host, whose address is \
             read at start and once per geo_interval"
                .to_owned(),
        );
    } else if capabilities.is_some_and(|capabilities| capabilities.echo.is_none())
        && config.proxies.health.echo_url.is_none()
    {
        warnings.push(format!(
            "the provider runs no echo of its own: every probe reads {}, whose operator sees \
             every proxy address on the probe's schedule; name your own echo in \
             proxies.health.echo_url for privacy",
            endpoints.echo
        ));
    }
    // A declared list may be the operator's own proxies, which can reach
    // the operator's networks: then a name that resolves there must be
    // refused before a proxy is asked for it (spec §19, F57).
    if (static_proxies > 0 || !sources.is_empty())
        && config.egress.mode == EgressMode::Proxies
        && !config.security.resolve_on_host
    {
        warnings.push(
            "a proxy list of yours is used without security.resolve_on_host: if any of its \
             proxies can reach your own networks, a page or a redirect can send a browser or \
             the http path to a name that resolves there; turn security.resolve_on_host on \
             unless every proxy is a provider's"
                .to_owned(),
        );
    }
    serde_json::json!({
        // What `auto` resolved to.
        "provider": provider,
        "capabilities": capabilities,
        "unsupported": capabilities.map(|capabilities| capabilities.unsupported()),
        "static_proxies": static_proxies,
        "plain_exits": plain_exits,
        "list_sources": sources
            .iter()
            .map(|source| {
                serde_json::json!({
                    "name": source.name,
                    "country": source.country,
                    "locale": source.locale,
                    "timezone": source.timezone,
                    "city": source.city,
                })
            })
            .collect::<Vec<_>>(),
        "health_endpoints": endpoints,
        "reputation": config.reputation.abuseipdb_key.is_some(),
        "warnings": warnings,
    })
}

/// Where requests leave from, and what deserves a second look.
fn egress(config: &Config) -> serde_json::Value {
    let egress = &config.egress;
    let direct = egress.mode == EgressMode::Direct;
    let mut warnings: Vec<String> = Vec::new();
    if direct && config.proxy_provider() != ResolvedProvider::None {
        warnings.push(
            "egress.mode is direct and a proxy provider is configured: the pool is idle, neither \
             synced, probed nor used"
                .to_owned(),
        );
    }
    if direct && egress.direct.country.is_none() && config.proxies.health.geo_url.is_none() {
        warnings.push(
            "egress.mode is direct with neither egress.direct.country nor \
             proxies.health.geo_url: no host persona can be made, and only level 0 works"
                .to_owned(),
        );
    }
    if !egress.direct.private_names.is_empty() {
        warnings.push(format!(
            "egress.direct.private_names lets {} name(s) resolve to a private or loopback \
             address on the host's own connection: {}",
            egress.direct.private_names.len(),
            egress.direct.private_names.join(", ")
        ));
    }
    let never: Vec<&str> = egress
        .direct
        .private_names
        .iter()
        .map(String::as_str)
        .filter(|name| {
            kage_core::policy::normalize_host(name)
                .is_some_and(|name| kage_core::ssrf::names_this_machine(&name))
        })
        .collect();
    if !never.is_empty() {
        warnings.push(format!(
            "egress.direct.private_names holds {}, which is refused all the same: no list opens \
             localhost, localdomain or a name under them",
            never.join(", ")
        ));
    }
    serde_json::json!({
        "mode": egress.mode,
        "plain": egress.plain_exit(),
        "plain_user_agent": egress.plain_user_agent(),
        "host_personas": if direct { egress.direct.personas } else { 0 },
        "level_one": kage_http::level_one_available(config),
        // Which engines' personas have it (ADR 0017): a request that only
        // others may serve is refused with `level_unavailable`.
        "level_one_engines": kage_http::level_one_engines(config)
            .iter()
            .map(|engine| engine.as_str())
            .collect::<Vec<_>>(),
        "warnings": warnings,
    })
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use tempfile::TempDir;

    use super::{DEFAULT_CONFIG_FILE, check, config_file};

    const DB_URL: &str = "postgres://kage:db-pass-4f9a@db.internal:5432/kage";
    const TOKEN: &str = "sidecar-token-77c1";
    // 32 bytes as 64 hexadecimal characters.
    const MASTER: &str = "0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e";

    /// The policy files shipped in the repository.
    fn shipped_policies() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../policies")
    }

    fn env(policies: &Path, extra: &[(&str, &str)]) -> Vec<(String, String)> {
        let mut pairs = vec![
            ("KAGE__DATABASE__URL".to_owned(), DB_URL.to_owned()),
            ("KAGE__SIDECAR__TOKEN".to_owned(), TOKEN.to_owned()),
            ("KAGE__SECRETS__MASTER_KEY".to_owned(), MASTER.to_owned()),
            (
                "KAGE__POLICIES__DIR".to_owned(),
                policies.to_str().unwrap().to_owned(),
            ),
        ];
        pairs.extend(
            extra
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned())),
        );
        pairs
    }

    fn run(file: Option<&Path>, env: Vec<(String, String)>) -> anyhow::Result<String> {
        let mut out = Vec::new();
        check(file, env, &mut out)?;
        Ok(String::from_utf8(out).unwrap())
    }

    #[test]
    fn prints_the_effective_configuration_with_secrets_redacted() {
        let output = run(
            None,
            env(
                &shipped_policies(),
                &[
                    ("KAGE__WEBSHARE__API_KEY", "ws-key-51aa"),
                    ("KAGE__REPUTATION__ABUSEIPDB_KEY", "abuse-key-93bd"),
                    ("KAGE__SERVER__BIND", "127.0.0.1:9000"),
                ],
            ),
        )
        .unwrap();

        for secret in [
            DB_URL,
            "db-pass-4f9a",
            TOKEN,
            MASTER,
            "ws-key-51aa",
            "abuse-key-93bd",
        ] {
            assert!(
                !output.contains(secret),
                "the output leaks {secret}:\n{output}"
            );
        }
        let report: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(report["config"]["database"]["url"], "[redacted]");
        assert_eq!(report["config"]["sidecar"]["token"], "[redacted]");
        assert_eq!(report["config"]["secrets"]["master_key"], "[redacted]");
        assert_eq!(report["config"]["webshare"]["api_key"], "[redacted]");
        assert_eq!(
            report["config"]["reputation"]["abuseipdb_key"],
            "[redacted]"
        );
        // Effective values: the override is in, the defaults are in.
        assert_eq!(report["config"]["server"]["bind"], "127.0.0.1:9000");
        assert_eq!(report["config"]["artifacts"]["retention_days"], 14);
        assert!(report["config_file"].is_null());
        assert!(output.ends_with("}\n"));
    }

    #[test]
    fn the_shipped_policies_validate_and_are_summarized() {
        let output = run(None, env(&shipped_policies(), &[])).unwrap();
        let report: serde_json::Value = serde_json::from_str(&output).unwrap();
        let policies = &report["policies"];

        // The detection pages, each with the floor of a person (spec §25).
        assert_eq!(policies["domains"], 7);
        assert_eq!(
            policies["pacing_profiles"],
            serde_json::json!(["fast", "human", "patient"])
        );
        assert!(policies["signature_rules"].as_u64().unwrap() >= 25);
        assert!(policies["signature_hints"].as_u64().unwrap() >= 10);
        assert_eq!(policies["consent_platforms"], 8);
    }

    #[test]
    fn the_proxy_provider_in_force_is_reported() {
        let report = |extra: &[(&str, &str)]| -> serde_json::Value {
            serde_json::from_str(&run(None, env(&shipped_policies(), extra)).unwrap()).unwrap()
        };

        // Nothing configured: no provider, and the pool's defaults are shown.
        let none = report(&[]);
        assert_eq!(none["proxies"]["provider"], "none");
        assert_eq!(none["proxies"]["static_proxies"], 0);
        assert_eq!(none["proxies"]["reputation"], false);
        assert_eq!(none["config"]["proxies"]["provider"], "auto");
        assert_eq!(none["config"]["proxies"]["replacements_per_month"], 5);
        assert_eq!(none["config"]["proxies"]["health"]["profile"], "chrome_149");
        assert_eq!(
            none["config"]["webshare"]["base_url"],
            "https://proxy.webshare.io/api/"
        );

        let webshare = report(&[
            ("KAGE__WEBSHARE__API_KEY", "ws-key-51aa"),
            ("KAGE__REPUTATION__ABUSEIPDB_KEY", "abuse-key-93bd"),
        ]);
        assert_eq!(webshare["proxies"]["provider"], "webshare");
        assert_eq!(webshare["proxies"]["reputation"], true);
        // Webshare offers everything and runs its own echo, which the
        // probes and the host's address read (ADR 0013).
        assert_eq!(webshare["proxies"]["unsupported"], serde_json::json!([]));
        assert_eq!(
            webshare["proxies"]["capabilities"]["echo"],
            "https://ipv4.webshare.io/"
        );
        assert_eq!(
            webshare["proxies"]["health_endpoints"]["echo"],
            "https://ipv4.webshare.io/"
        );
        assert_eq!(
            webshare["proxies"]["health_endpoints"]["host_ip"],
            "https://ipv4.webshare.io/"
        );
        assert_eq!(webshare["proxies"]["warnings"], serde_json::json!([]));

        // A file without an entry is a declared list, and said (F508).
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("proxies.txt");
        std::fs::write(&file, "").unwrap();
        let empty = report(&[("KAGE__PROXIES__STATIC_LIST_FILE", file.to_str().unwrap())]);
        assert_eq!(empty["proxies"]["provider"], "static");
        assert_eq!(empty["proxies"]["static_proxies"], 0);
        let said = empty["proxies"]["warnings"].to_string();
        assert!(
            said.contains("the declared proxy list names no proxy"),
            "{said}"
        );

        // A static list is counted, and never printed.
        let output = run(
            None,
            env(
                &shipped_policies(),
                &[(
                    "KAGE__PROXIES__STATIC_LIST",
                    "198.51.100.10:8080:user-c41d:pass-77aa:AT\n198.51.100.11:8080:user-c41d:pass-77aa",
                )],
            ),
        )
        .unwrap();
        assert!(!output.contains("pass-77aa") && !output.contains("user-c41d"));
        let fixed: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(fixed["proxies"]["provider"], "static");
        assert_eq!(fixed["proxies"]["static_proxies"], 2);
        assert_eq!(fixed["config"]["proxies"]["static_list"], "[redacted]");
        // A declared list lists only; its probes read the public echo and
        // the host's address another one; an entry without a country is a
        // plain exit, and both are said.
        assert_eq!(
            fixed["proxies"]["unsupported"],
            serde_json::json!(["replacement", "replaced_log", "account", "stats"])
        );
        assert_eq!(
            fixed["proxies"]["health_endpoints"]["echo"],
            "https://checkip.amazonaws.com/"
        );
        assert_eq!(
            fixed["proxies"]["health_endpoints"]["host_ip"],
            "https://api.ipify.org/"
        );
        assert_eq!(
            fixed["proxies"]["plain_exits"],
            serde_json::json!(["198.51.100.11:8080"])
        );
        let warnings = fixed["proxies"]["warnings"].as_array().unwrap();
        assert_eq!(warnings.len(), 3, "{warnings:?}");
        assert!(
            warnings[0]
                .as_str()
                .unwrap()
                .contains("1 entry of the declared proxy list name no country"),
            "{warnings:?}"
        );
        assert!(
            warnings[1]
                .as_str()
                .unwrap()
                .contains("whose operator sees every proxy address"),
            "{warnings:?}"
        );
    }

    #[test]
    fn the_lists_served_at_a_url_are_named_and_their_urls_are_not() {
        let output = run(
            None,
            env(
                &shipped_policies(),
                &[(
                    "KAGE__LIST_URL__SOURCES",
                    "sources:\n  - {name: vienna, url: 'https://v.example/hidden-1', country: AT}\n  \
                     - {name: exits, url: 'https://v.example/hidden-2'}\n",
                )],
            ),
        )
        .unwrap();
        assert!(!output.contains("hidden") && !output.contains("v.example"));
        let served: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(served["proxies"]["provider"], "list_url");
        assert_eq!(served["proxies"]["list_sources"][0]["name"], "vienna");
        assert_eq!(served["proxies"]["list_sources"][0]["country"], "AT");
        let warnings = served["proxies"]["warnings"].to_string();
        assert!(
            warnings.contains("list_url.sources without a country: exits;"),
            "{warnings}"
        );
    }

    #[test]
    fn a_declared_list_without_the_hosts_lookup_is_warned_about() {
        // F57: a declared list may be proxies of the operator's own, which
        // can reach the operator's networks: without the host's lookup it is
        // said, with it not.
        let report = |extra: &[(&str, &str)]| -> Vec<String> {
            let mut vars = vec![(
                "KAGE__PROXIES__STATIC_LIST",
                "198.51.100.10:8080:user-c41d:pass-77aa:AT",
            )];
            vars.extend_from_slice(extra);
            let output: serde_json::Value =
                serde_json::from_str(&run(None, env(&shipped_policies(), &vars)).unwrap()).unwrap();
            output["proxies"]["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .map(|warning| warning.as_str().unwrap().to_owned())
                .collect()
        };
        let without = report(&[]);
        assert!(
            without
                .iter()
                .any(|warning| warning.contains("without security.resolve_on_host")),
            "{without:?}"
        );
        let with = report(&[("KAGE__SECURITY__RESOLVE_ON_HOST", "true")]);
        assert!(
            with.iter()
                .all(|warning| !warning.contains("resolve_on_host")),
            "{with:?}"
        );
    }

    #[test]
    fn where_requests_leave_from_is_reported_and_a_crossing_is_refused() {
        let report = |file: Option<&Path>, extra: &[(&str, &str)]| -> serde_json::Value {
            serde_json::from_str(&run(file, env(&shipped_policies(), extra)).unwrap()).unwrap()
        };

        // The pool, as in 1.x: level 0 through it, nothing to look at.
        let pooled = report(None, &[]);
        assert_eq!(pooled["egress"]["mode"], "proxies");
        assert_eq!(pooled["egress"]["plain"], "pool");
        assert_eq!(pooled["egress"]["host_personas"], 0);
        assert_eq!(pooled["egress"]["level_one"], false);
        assert_eq!(pooled["egress"]["level_one_engines"], serde_json::json!([]));
        assert_eq!(pooled["egress"]["warnings"], serde_json::json!([]));
        assert!(
            pooled["egress"]["plain_user_agent"]
                .as_str()
                .unwrap()
                .starts_with("kage/")
        );

        // The host's own connection, with an idle pool and private names.
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("kage.yaml");
        std::fs::write(
            &file,
            "egress:\n  mode: direct\n  direct:\n    personas: 2\n    private_names: [fixture.kage.test]\n",
        )
        .unwrap();
        let direct = report(
            Some(&file),
            &[
                ("KAGE__WEBSHARE__API_KEY", "ws-key-51aa"),
                ("KAGE__ENGINES__CHROMIUM__BROWSER_MAJOR", "149"),
            ],
        );
        assert_eq!(direct["egress"]["mode"], "direct");
        assert_eq!(direct["egress"]["plain"], "host");
        assert_eq!(direct["egress"]["host_personas"], 2);
        assert_eq!(direct["egress"]["level_one"], true);
        assert_eq!(
            direct["egress"]["level_one_engines"],
            serde_json::json!(["chromium"])
        );
        let warnings = direct["egress"]["warnings"].as_array().unwrap();
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(warnings[0].as_str().unwrap().contains("the pool is idle"));
        assert!(warnings[1].as_str().unwrap().contains("fixture.kage.test"));
        // The probe's keys are unused under direct, and the host's address
        // never comes from the provider's echo (ADR 0013, consult 4d).
        let unused = direct["proxies"]["warnings"].as_array().unwrap();
        let unused = unused
            .iter()
            .filter_map(|warning| warning.as_str()?.split_once(" are unused"))
            .collect::<Vec<_>>();
        assert_eq!(unused.len(), 1, "{unused:?}");
        // How often the host's address is read is geo_interval's (F717).
        let (keys, rest) = unused[0];
        assert!(keys.contains("host_ip_refresh"), "{keys}");
        assert!(
            rest.contains("read at start and once per geo_interval"),
            "{rest}"
        );
        assert_eq!(
            direct["proxies"]["health_endpoints"]["host_ip"],
            "https://api.ipify.org/"
        );

        // Neither a declared country nor a lookup: only level 0.
        let blind_file = dir.path().join("blind.yaml");
        std::fs::write(
            &blind_file,
            "egress:\n  mode: direct\nproxies:\n  health:\n    geo_url: null\n",
        )
        .unwrap();
        let blind = report(Some(&blind_file), &[]);
        let warnings = blind["egress"]["warnings"].as_array().unwrap();
        assert!(
            warnings
                .iter()
                .any(|warning| warning.as_str().unwrap().contains("only level 0 works")),
            "{warnings:?}"
        );

        // Both crossings are refused.
        for (mode, plain, said) in [
            ("proxies", "host", "egress.plain host is refused"),
            ("direct", "pool", "egress.plain pool is refused"),
        ] {
            let message = format!(
                "{:#}",
                run(
                    None,
                    env(
                        &shipped_policies(),
                        &[("KAGE__EGRESS__MODE", mode), ("KAGE__EGRESS__PLAIN", plain)],
                    ),
                )
                .unwrap_err()
            );
            assert!(message.contains(said), "{message}");
        }
    }

    #[test]
    fn a_listed_name_that_no_list_opens_is_warned_about() {
        // F613: no list opens this machine's own names, and it says so.
        let dir = TempDir::new().unwrap();
        let own_file = dir.path().join("own.yaml");
        std::fs::write(
            &own_file,
            "egress:\n  mode: direct\n  direct:\n    private_names: [nas.home.arpa, LocalHost., db.localdomain]\n",
        )
        .unwrap();
        let own: serde_json::Value =
            serde_json::from_str(&run(Some(&own_file), env(&shipped_policies(), &[])).unwrap())
                .unwrap();
        let warnings = own["egress"]["warnings"].as_array().unwrap();
        let never: Vec<&str> = warnings
            .iter()
            .filter_map(|warning| warning.as_str())
            .filter(|warning| warning.contains("refused all the same"))
            .collect();
        assert_eq!(never.len(), 1, "{warnings:?}");
        assert!(never[0].contains("LocalHost., db.localdomain"), "{never:?}");
        assert!(!never[0].contains("nas.home.arpa"), "{never:?}");
    }

    #[test]
    fn a_probe_profile_this_build_does_not_ship_fails_the_check() {
        let error = run(
            None,
            env(
                &shipped_policies(),
                &[("KAGE__PROXIES__HEALTH__PROFILE", "chrome_1")],
            ),
        )
        .unwrap_err();

        let message = format!("{error:#}");
        assert!(message.contains("configuration is invalid"), "{message}");
        assert!(message.contains("proxies.health.profile"), "{message}");
        assert!(message.contains("chrome_149"), "{message}");

        // A master key that is not 32 bytes of hex fails earlier, and is
        // not echoed.
        let mut pairs = env(&shipped_policies(), &[]);
        pairs.retain(|(name, _)| name != "KAGE__SECRETS__MASTER_KEY");
        pairs.push((
            "KAGE__SECRETS__MASTER_KEY".to_owned(),
            "not-a-key-5a5a".to_owned(),
        ));
        let message = format!("{:#}", run(None, pairs).unwrap_err());
        assert!(message.contains("64 hexadecimal characters"), "{message}");
        assert!(!message.contains("not-a-key-5a5a"), "{message}");
    }

    #[test]
    fn the_http_path_reports_its_profiles_and_refuses_an_engine_it_cannot_serve() {
        let report: serde_json::Value =
            serde_json::from_str(&run(None, env(&shipped_policies(), &[])).unwrap()).unwrap();
        let http = &report["http"];
        assert_eq!(http["exact_profiles"]["chromium"][0], 149);
        assert_eq!(http["exact_profiles"]["firefox"][0], 151);
        assert_eq!(http["verified_majors"], serde_json::json!(["firefox-156"]));
        assert_eq!(http["own_profiles"], serde_json::json!(["firefox_156"]));
        assert!(http["engines"]["chromium"]["browser_major"].is_null());
        assert_eq!(http["fingerprint_fixtures"], 9);
        // The defaults of the new sections are part of the effective
        // configuration.
        assert_eq!(report["config"]["http"]["max_redirects"], 10);
        assert_eq!(report["config"]["http"]["fetch_subresources"], false);
        assert_eq!(
            report["config"]["selftest"]["http"]["third_party_url"],
            "https://tls.peet.ws/api/all"
        );

        // An engine whose browser has an exact profile.
        let served: serde_json::Value = serde_json::from_str(
            &run(
                None,
                env(
                    &shipped_policies(),
                    &[("KAGE__ENGINES__CHROMIUM__BROWSER_MAJOR", "149")],
                ),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            served["http"]["engines"]["chromium"]["profile"],
            "chrome_149"
        );

        // The engines of this release, Chrome 155 and Camoufox 156: Kage's
        // own profile fits Camoufox's capture, so its personas have level
        // 1; Chrome's capture proved that no profile this build can make
        // fits, so the check accepts it and says that its personas are
        // browser-only (ADR 0017).
        let released: serde_json::Value = serde_json::from_str(
            &run(
                None,
                env(
                    &shipped_policies(),
                    &[
                        ("KAGE__ENGINES__CHROMIUM__BROWSER_MAJOR", "155"),
                        ("KAGE__ENGINES__FIREFOX__BROWSER_MAJOR", "156"),
                    ],
                ),
            )
            .unwrap(),
        )
        .unwrap();
        let http = &released["http"];
        assert_eq!(http["engines"]["firefox"]["browser_major"], 156);
        assert_eq!(http["engines"]["firefox"]["profile"], "firefox_156");
        assert_eq!(http["engines"]["firefox"]["level_one"], true);
        assert!(http["engines"]["chromium"]["profile"].is_null());
        assert_eq!(http["engines"]["chromium"]["level_one"], false);
        assert_eq!(
            http["browser_only_majors"],
            serde_json::json!(["chromium-155"])
        );
        assert_eq!(http["level_one_engines"], serde_json::json!(["firefox"]));
        assert_eq!(released["egress"]["level_one"], true);
        assert_eq!(
            released["egress"]["level_one_engines"],
            serde_json::json!(["firefox"])
        );
        assert_eq!(http["browser_captures"], 2);

        // An engine upgrade past the captures must not pass unnoticed.
        let error = run(
            None,
            env(
                &shipped_policies(),
                &[("KAGE__ENGINES__FIREFOX__BROWSER_MAJOR", "153")],
            ),
        )
        .unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains("configuration is invalid"), "{message}");
        assert!(
            message.contains("engines.firefox.browser_major"),
            "{message}"
        );
        assert!(message.contains("firefox 153"), "{message}");

        // Firefox on Linux cannot be the probe's profile.
        let error = run(
            None,
            env(
                &shipped_policies(),
                &[
                    ("KAGE__PROXIES__HEALTH__PROFILE", "firefox_151"),
                    ("KAGE__PROXIES__HEALTH__PLATFORM", "linux"),
                ],
            ),
        )
        .unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains("proxies.health.profile"), "{message}");
        assert!(message.contains("User-Agent"), "{message}");
    }

    #[test]
    fn reads_the_configuration_file_and_reports_it() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("kage.yaml");
        std::fs::write(&file, "artifacts:\n  retention_days: 3\n").unwrap();

        let output = run(Some(&file), env(&shipped_policies(), &[])).unwrap();
        let report: serde_json::Value = serde_json::from_str(&output).unwrap();

        assert_eq!(report["config"]["artifacts"]["retention_days"], 3);
        assert_eq!(report["config_file"], file.to_str().unwrap());
    }

    #[test]
    fn a_missing_secret_fails_and_names_the_variable() {
        let mut pairs = env(&shipped_policies(), &[]);
        pairs.retain(|(name, _)| name != "KAGE__SIDECAR__TOKEN");

        let error = run(None, pairs).unwrap_err();

        let message = format!("{error:#}");
        assert!(message.contains("configuration is invalid"), "{message}");
        assert!(message.contains("KAGE__SIDECAR__TOKEN"), "{message}");
        assert!(!message.contains("db-pass-4f9a"), "{message}");
    }

    #[test]
    fn an_invalid_policy_file_fails_and_names_the_file() {
        let dir = TempDir::new().unwrap();
        for name in [
            "domains.yaml",
            "pacing-profiles.yaml",
            "block-signatures.yaml",
        ] {
            std::fs::copy(shipped_policies().join(name), dir.path().join(name)).unwrap();
        }
        std::fs::write(
            dir.path().join("domains.yaml"),
            "defaults:\n  render: sideways\n",
        )
        .unwrap();

        let error = run(None, env(dir.path(), &[])).unwrap_err();

        let message = format!("{error:#}");
        assert!(message.contains("policies are invalid"), "{message}");
        assert!(message.contains("domains.yaml"), "{message}");

        let missing = run(None, env(&dir.path().join("nowhere"), &[])).unwrap_err();
        assert!(format!("{missing:#}").contains("cannot read"));

        // The consent dialogs are checked with the rest (F89).
        std::fs::copy(
            shipped_policies().join("domains.yaml"),
            dir.path().join("domains.yaml"),
        )
        .unwrap();
        std::fs::write(dir.path().join("consent-dialogs.yaml"), "look: 1h\n").unwrap();
        let error = run(None, env(dir.path(), &[])).unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains("consent-dialogs.yaml"), "{message}");
    }

    #[test]
    fn the_default_file_is_used_only_when_it_exists() {
        assert_eq!(
            config_file(Some(PathBuf::from("/etc/kage/custom.yaml"))),
            Some(PathBuf::from("/etc/kage/custom.yaml"))
        );
        // The tests run in the crate directory, which has no kage.yaml.
        assert!(!Path::new(DEFAULT_CONFIG_FILE).exists());
        assert_eq!(config_file(None), None);
    }
}
