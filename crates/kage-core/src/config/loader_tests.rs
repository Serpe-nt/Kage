//! What the loader takes and what it cannot mean (F132, F133, F136, F137).

use std::time::Duration;

use super::{Config, ConfigError, MAX_DATABASE_CONNECTIONS, defaults};
use crate::domain::Engine;
use crate::persona::FirefoxGenerator;

const DB_URL: &str = "postgres://kage:db-pass-4f9a@db.internal:5432/kage";
const TOKEN: &str = "sidecar-token-77c1";
const MASTER: &str = "0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e";

fn with(extra: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut all: Vec<(String, String)> = [
        ("KAGE__DATABASE__URL", DB_URL),
        ("KAGE__SIDECAR__TOKEN", TOKEN),
        ("KAGE__SECRETS__MASTER_KEY", MASTER),
    ]
    .iter()
    .chain(extra)
    .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
    .collect();
    // The last one given wins, as in a process's environment.
    all.dedup_by(|later, earlier| later.0 == earlier.0);
    all
}

fn refused(result: Result<Config, ConfigError>) -> String {
    match result {
        Err(ConfigError::Invalid(message)) => message,
        other => panic!("expected an invalid configuration, got {other:?}"),
    }
}

#[test]
fn the_defaults_layer_reads_back_as_the_defaults_and_holds_no_secret() {
    let tree = defaults().unwrap();
    for secret in super::SECRETS {
        let (section, key) = secret.key.split_once('.').unwrap();
        assert!(tree[section].get(key).is_none(), "{}", secret.key);
    }
    let loaded = Config::load(None, with(&[])).unwrap();
    // Everything but the secrets is the defaults' own.
    let mut shown = loaded.redacted();
    for secret in super::SECRETS {
        let (section, key) = secret.key.split_once('.').unwrap();
        if let Some(section) = shown
            .get_mut(section)
            .and_then(serde_json::Value::as_object_mut)
        {
            section.remove(key);
        }
    }
    assert_eq!(shown, tree);
}

#[test]
fn a_member_of_an_object_is_set_alone_by_the_environment_and_by_the_file() {
    // F132 (cli-01): every one of the twenty keys that were refused.
    let defaults = Config::load(None, with(&[])).unwrap();
    let most = defaults.personas.warmup.visits.max + 5;
    let alone = Config::load(
        None,
        with(&[("KAGE__PERSONAS__WARMUP__VISITS__MAX", &most.to_string())]),
    )
    .unwrap();
    assert_eq!(alone.personas.warmup.visits.max, most);
    assert_eq!(
        alone.personas.warmup.visits.min,
        defaults.personas.warmup.visits.min
    );
    // Each of them set to its own default, alone, as cli-01 asked.
    let tree = super::defaults().unwrap();
    for key in [
        "browser.scroll_depth.min",
        "browser.scroll_depth.max",
        "personas.warmup.active_hours.from",
        "personas.warmup.active_hours.until",
        "personas.warmup.first_visit_after.min",
        "personas.warmup.first_visit_after.max",
        "personas.warmup.gap.median",
        "personas.warmup.gap.p95",
        "personas.warmup.visits.min",
        "personas.warmup.visits.max",
        "scheduler.active_hours.up.from",
        "scheduler.active_hours.up.until",
        "scheduler.active_hours.to_bed.from",
        "scheduler.active_hours.to_bed.until",
        "scheduler.retry_pause.min",
        "scheduler.retry_pause.median",
        "scheduler.retry_pause.p95",
        "scheduler.visit_start_spacing.min",
        "scheduler.visit_start_spacing.median",
        "scheduler.visit_start_spacing.p95",
    ] {
        let value = key
            .split('.')
            .fold(&tree, |value, member| &value[member])
            .clone();
        // A text goes in quotes in figment's grammar, a number as it is.
        let value = match value {
            serde_json::Value::String(text) => format!("{text:?}"),
            other => other.to_string(),
        };
        let name = format!("KAGE__{}", key.to_ascii_uppercase().replace('.', "__"));
        let loaded = Config::load(None, with(&[(name.as_str(), value.as_str())]));
        assert!(loaded.is_ok(), "{name}={value}: {loaded:?}");
    }

    // The same in a file that holds nothing else.
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("kage.yaml");
    std::fs::write(&file, "personas:\n  warmup:\n    visits:\n      max: 7\n").unwrap();
    let from_file = Config::load(Some(&file), with(&[])).unwrap();
    assert_eq!(from_file.personas.warmup.visits.max, 7);
    assert_eq!(
        from_file.personas.warmup.visits.min,
        defaults.personas.warmup.visits.min
    );
    // The environment over the file, member by member.
    let both = Config::load(
        Some(&file),
        with(&[("KAGE__PERSONAS__WARMUP__VISITS__MIN", "3")]),
    )
    .unwrap();
    assert_eq!(
        (
            both.personas.warmup.visits.min,
            both.personas.warmup.visits.max
        ),
        (3, 7)
    );
    // A list is still replaced whole, not merged with the default.
    std::fs::write(
        &file,
        "personas:\n  mix:\n    - { engine: firefox, os: windows, weight: 1 }\n",
    )
    .unwrap();
    let mix = Config::load(Some(&file), with(&[])).unwrap().personas.mix;
    assert_eq!(mix.len(), 1);
    assert_eq!(mix[0].engine, Engine::Firefox);
}

#[test]
fn null_from_the_environment_switches_an_optional_key_off() {
    // F137 (cli-13): as `null` in the file does.
    let on = Config::load(None, with(&[])).unwrap();
    assert!(on.proxies.health.geo_url.is_some());
    let off = Config::load(
        None,
        with(&[
            ("KAGE__PROXIES__HEALTH__GEO_URL", "null"),
            ("KAGE__PROXIES__HEALTH__CONFIRM_URL", " null "),
        ]),
    )
    .unwrap();
    assert_eq!(off.proxies.health.geo_url, None);
    assert_eq!(off.proxies.health.confirm_url, None);
    // A key that must have a value says so.
    let message = refused(Config::load(None, with(&[("KAGE__SERVER__BIND", "null")])));
    assert!(message.contains("server.bind"), "{message}");
}

#[test]
fn a_url_key_refuses_credentials_and_never_repeats_them() {
    // F133 (cli-06).
    for (name, value) in [
        ("KAGE__SIDECAR__CHROMIUM_URL", "http://u:p4ss-w0rd@a.test:1"),
        ("KAGE__SIDECAR__FIREFOX_URL", "http://u:p4ss-w0rd@a.test:1"),
        (
            "KAGE__SERVER__CORS_ALLOWED_ORIGINS",
            "[\"https://u:p4ss-w0rd@console.test\"]",
        ),
        (
            "KAGE__SELFTEST__BROWSER__PAGES",
            "[{id=\"own\",kind=\"echo\",url=\"https://u:p4ss-w0rd@echo.test/\"}]",
        ),
        // QA round four, api-01: taken and printed before, and over http
        // repeated in the refusal.
        (
            "KAGE__PERSONAS__WARMUP__SITES",
            "[{url=\"https://u:p4ss-w0rd@warm.test/\"}]",
        ),
        (
            "KAGE__PERSONAS__WARMUP__SITES",
            "[{url=\"http://u:p4ss-w0rd@warm.test/\"}]",
        ),
    ] {
        let message = refused(Config::load(None, with(&[(name, value)])));
        assert!(!message.contains("p4ss-w0rd"), "{name}: {message}");
        assert!(
            message.contains("credentials")
                || message.contains("not an origin")
                || message.contains("not an https URL"),
            "{name}: {message}"
        );
    }
}

#[test]
fn a_database_url_names_only_parameters_the_driver_reads() {
    // F133 (cli-08): a misspelt parameter would be logged with its value.
    let message = refused(Config::load(
        None,
        with(&[(
            "KAGE__DATABASE__URL",
            "postgres://kage@db/kage?passwd=s3cret-v4lue",
        )]),
    ));
    assert!(message.contains("\"passwd\""), "{message}");
    assert!(!message.contains("s3cret-v4lue"), "{message}");
    for url in [
        "postgres://kage@db/kage?sslmode=require&application_name=kage",
        "postgres://kage@db/kage?options[search_path]=kage&statement-cache-capacity=100",
        "postgresql://kage:pw@db:5432/kage",
    ] {
        assert!(
            Config::load(None, with(&[("KAGE__DATABASE__URL", url)])).is_ok(),
            "{url}"
        );
    }
}

#[test]
fn values_the_program_cannot_count_with_are_refused() {
    // F137 (cli-07): each of them panicked a sweep or exhausted memory.
    for (name, value, key) in [
        (
            "KAGE__PERSONAS__RETENTION_DAYS",
            "4294967295",
            "personas.retention_days",
        ),
        (
            "KAGE__PERSONAS__ARCHIVE_AFTER",
            "99999999d",
            "personas.archive_after",
        ),
        (
            "KAGE__PROXIES__HEALTH__INTERVAL",
            "99999999d",
            "proxies.health.interval",
        ),
        (
            "KAGE__DATABASE__MAX_CONNECTIONS",
            "4294967295",
            "database.max_connections",
        ),
    ] {
        let message = refused(Config::load(None, with(&[(name, value)])));
        // A duration beyond ten years is refused as it is read, the key
        // named by the reader (api-08); the others by the check after it.
        if value.ends_with('d') {
            assert!(message.contains(key), "{name}: {message}");
            assert!(message.contains("at most 3650d"), "{name}: {message}");
        } else {
            assert!(message.starts_with(key), "{name}: {message}");
        }
    }
    // QA round three api-08: a fetch and a session panicked on a date
    // counted with these, and `config check` took them.
    for (name, value, key) in [
        (
            "KAGE__ARTIFACTS__RETENTION_DAYS",
            "4294967295",
            "artifacts.retention_days",
        ),
        ("KAGE__JOBS__RETENTION_DAYS", "3651", "jobs.retention_days"),
        (
            "KAGE__PERSONAS__UPGRADE_BACKUP_DAYS",
            "4294967295",
            "personas.upgrade_backup_days",
        ),
    ] {
        let message = refused(Config::load(None, with(&[(name, value)])));
        assert!(message.starts_with(key), "{name}: {message}");
        assert!(message.contains("3650"), "{name}: {message}");
    }
    // Every duration key: the bound is the duration's own.
    for (name, key) in [
        ("KAGE__SESSIONS__MAX_LIFETIME", "sessions.max_lifetime"),
        ("KAGE__JOBS__MAX_AGE", "jobs.max_age"),
        ("KAGE__JOBS__IDEMPOTENCY_TTL", "jobs.idempotency_ttl"),
        ("KAGE__CACHE__MAX_TTL", "cache.max_ttl"),
        ("KAGE__PROXIES__REPLACE_AFTER", "proxies.replace_after"),
        (
            "KAGE__WEBHOOKS__MAX_RETRY_AFTER",
            "webhooks.max_retry_after",
        ),
    ] {
        let message = refused(Config::load(None, with(&[(name, "200000000d")])));
        assert!(message.contains(key), "{name}: {message}");
        assert!(message.contains("at most 3650d"), "{name}: {message}");
    }
    for (name, value) in [
        ("KAGE__ARTIFACTS__RETENTION_DAYS", "3650"),
        ("KAGE__SESSIONS__MAX_LIFETIME", "3650d"),
    ] {
        assert!(Config::load(None, with(&[(name, value)])).is_ok(), "{name}");
    }
    // F607: a job says that it uses its session as it renews its lease (1m).
    let idle = |ttl| Config::load(None, with(&[("KAGE__SESSIONS__IDLE_TTL", ttl)]));
    let message = refused(idle("59s"));
    assert!(message.starts_with("sessions.idle_ttl (59s)"), "{message}");
    assert!(idle("1m").is_ok());
    let most = MAX_DATABASE_CONNECTIONS.to_string();
    let at_most = Config::load(None, with(&[("KAGE__DATABASE__MAX_CONNECTIONS", &most)]));
    assert!(at_most.is_ok());
    let day = Config::load(None, with(&[("KAGE__PROXIES__HEALTH__INTERVAL", "1d")])).unwrap();
    assert_eq!(day.proxies.health.interval.get(), Duration::from_hours(24));
}

#[test]
fn the_host_personas_engines_are_the_mixs() {
    // F137 (cli-09).
    let direct = [
        ("KAGE__EGRESS__MODE", "direct"),
        ("KAGE__EGRESS__DIRECT__COUNTRY", "DE"),
        (
            "KAGE__PERSONAS__MIX",
            "[{engine=\"firefox\",os=\"windows\",weight=1}]",
        ),
    ];
    let mut outside = direct.to_vec();
    outside.push(("KAGE__EGRESS__DIRECT__ENGINES", "[\"chromium\"]"));
    let message = refused(Config::load(None, with(&outside)));
    assert!(
        message.starts_with("egress.direct.engines names chromium"),
        "{message}"
    );
    let mut inside = direct.to_vec();
    inside.push(("KAGE__EGRESS__DIRECT__ENGINES", "[\"firefox\"]"));
    assert!(Config::load(None, with(&inside)).is_ok());
}

/// F659: what the scheduler waits for is what the persona manager makes.
#[test]
fn the_personas_to_come_are_those_of_the_mix_and_the_mode() {
    let made = |extra: &[(&str, &str)]| {
        let config = Config::load(None, with(extra)).unwrap();
        let mix = config.persona_mix();
        mix.iter().map(|entry| entry.engine).collect::<Vec<_>>()
    };
    let (chromium, firefox) = (Engine::Chromium, Engine::Firefox);
    assert_eq!(made(&[]), [chromium, firefox, firefox]);
    let named = ("KAGE__EGRESS__DIRECT__ENGINES", "[\"chromium\"]");
    // Under `proxies` nothing goes by the host's engines.
    assert_eq!(made(&[named]), [chromium, firefox, firefox]);
    let direct = [
        ("KAGE__EGRESS__MODE", "direct"),
        ("KAGE__EGRESS__DIRECT__COUNTRY", "DE"),
        named,
    ];
    assert_eq!(made(&direct), [chromium]);
    let weightless = (
        "KAGE__PERSONAS__MIX",
        "[{engine=\"firefox\",os=\"windows\",weight=1},{engine=\"chromium\",os=\"linux\",weight=0}]",
    );
    assert_eq!(made(&[weightless]), [firefox]);
}

#[test]
fn the_firefox_generator_is_the_one_there_was_unless_another_is_named() {
    // ADR 0019.
    let shipped = Config::load(None, with(&[])).unwrap();
    assert_eq!(
        shipped.engines.firefox.generator,
        FirefoxGenerator::CamoufoxJs
    );
    let named = |name: &'static str| [("KAGE__ENGINES__FIREFOX__GENERATOR", name)];
    let second = Config::load(None, with(&named("camoufox"))).unwrap();
    assert_eq!(second.engines.firefox.generator, FirefoxGenerator::Camoufox);
    assert!(Config::load(None, with(&named("fpgen"))).is_err());

    // It makes no Linux persona: a mix with one is refused, not served by
    // the other generator.
    let mix = (
        "KAGE__PERSONAS__MIX",
        "[{engine=\"firefox\",os=\"linux\",weight=1}]",
    );
    assert!(Config::load(None, with(&[mix])).is_ok());
    let message = refused(Config::load(None, with(&[mix, named("camoufox")[0]])));
    assert!(
        message.starts_with("engines.firefox.generator is camoufox, which makes no linux"),
        "{message}"
    );
}

#[test]
fn a_wildcard_is_no_private_name_and_no_origin() {
    // F136 (auth-05, cli-12).
    let message = refused(Config::load(
        None,
        with(&[
            ("KAGE__EGRESS__MODE", "direct"),
            ("KAGE__EGRESS__DIRECT__COUNTRY", "DE"),
            ("KAGE__EGRESS__DIRECT__PRIVATE_NAMES", "[\"*.kage.test\"]"),
        ]),
    ));
    assert!(message.contains("wildcard"), "{message}");
    let message = refused(Config::load(
        None,
        with(&[(
            "KAGE__SERVER__CORS_ALLOWED_ORIGINS",
            "[\"https://*.example.invalid\"]",
        )]),
    ));
    assert!(
        message.starts_with("server.cors_allowed_origins"),
        "{message}"
    );
}

#[test]
fn the_guard_knows_the_operators_names_under_direct_only() {
    // F613: the list opens a name on the host's own connection and nothing
    // under the pool; a webhook's guard never knows it.
    let names = ("KAGE__EGRESS__DIRECT__PRIVATE_NAMES", "[\"nas.home.arpa\"]");
    let country = ("KAGE__EGRESS__DIRECT__COUNTRY", "DE");
    let nas = url::Url::parse("http://nas.home.arpa/").unwrap();
    let direct = Config::load(
        None,
        with(&[("KAGE__EGRESS__MODE", "direct"), country, names]),
    )
    .unwrap();
    assert!(crate::ssrf::check_url(&nas, &direct.ssrf()).is_ok());
    assert!(crate::ssrf::check_url(&nas, &direct.security.ssrf()).is_err());

    let pool = Config::load(None, with(&[names])).unwrap();
    assert_eq!(pool.egress.direct.private_names, ["nas.home.arpa"]);
    assert_eq!(pool.egress.private_names(), [""; 0]);
    assert_eq!(pool.ssrf(), pool.security.ssrf());
    assert!(crate::ssrf::check_url(&nas, &pool.ssrf()).is_err());
}

#[test]
fn a_refused_value_names_its_key_and_where_it_came_from() {
    // QA round four, api-03: the message said `"global.robots.ttl" in
    // (alloc::string::String, figment::value::value::Value)` for a variable,
    // and "YAML source string" for the file, naming neither.
    let from_env = refused(Config::load(
        None,
        with(&[("KAGE__CACHE__MAX_TTL", "3651d")]),
    ));
    assert!(from_env.starts_with("cache.max_ttl: "), "{from_env}");
    assert!(from_env.contains("at most 3650d"), "{from_env}");
    assert!(
        from_env.contains("the environment variable KAGE__CACHE__MAX_TTL"),
        "{from_env}"
    );
    let typed = refused(Config::load(
        None,
        with(&[("KAGE__JOBS__MAX_ITEMS", "abc")]),
    ));
    assert!(typed.starts_with("jobs.max_items: "), "{typed}");
    assert!(typed.contains("KAGE__JOBS__MAX_ITEMS"), "{typed}");
    // A member of a list a variable set is that variable's.
    let member = refused(Config::load(
        None,
        with(&[("KAGE__PERSONAS__WARMUP__SITES", "[{url={a=1}}]")]),
    ));
    assert!(member.contains("KAGE__PERSONAS__WARMUP__SITES"), "{member}");

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("kage.yaml");
    std::fs::write(&file, "cache:\n  max_ttl: 3651d\n").unwrap();
    let from_file = refused(Config::load(Some(&file), with(&[])));
    assert!(from_file.starts_with("cache.max_ttl: "), "{from_file}");
    assert!(
        from_file.contains(&file.display().to_string()),
        "{from_file}"
    );
    // The environment wins over the file, and is named.
    let both = refused(Config::load(
        Some(&file),
        with(&[("KAGE__CACHE__MAX_TTL", "9999d")]),
    ));
    assert!(both.contains("KAGE__CACHE__MAX_TTL"), "{both}");

    for message in [&from_env, &typed, &member, &from_file, &both] {
        for inside in [
            "alloc::",
            "figment::",
            "YAML source string",
            "global.",
            "default.",
        ] {
            assert!(!message.contains(inside), "{inside}: {message}");
        }
    }
}

#[test]
fn a_refused_setting_is_named_and_its_value_is_not_repeated() {
    // F511: a space is missing after a key, so its section is one text.
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("kage.yaml");
    let from_file = format!(" (from {})", file.display());
    for (text, extra, begins) in [
        (
            "webshare:\n  api_key:hunter2\n",
            None,
            "webshare: found a text, expected a section",
        ),
        (
            "proxies:\n  198.51.100.7:8080:user:hunter2\n",
            None,
            "proxies: found a text, expected a section",
        ),
        (
            "list_url:\n  https://lists.test/hunter2\n",
            None,
            "list_url: found a text, expected a section",
        ),
        (
            "server:\n  \"bind:hunter2\": 1\n",
            None,
            "server.(no name): unknown key, expected one of ",
        ),
        ("webshare:hunter2\n", None, ""),
        // A variable that sets a key of the section replaced the text: what
        // stood there was dropped without a word.
        (
            "database:\n  max_connections:hunter2\n",
            None,
            "database: found a text, expected a section",
        ),
        (
            "webshare:\n  - hunter2\n",
            Some(("KAGE__WEBSHARE__API_KEY", "key")),
            "webshare: found a list, expected a section",
        ),
        (
            "personas:\n  warmup: hunter2\n",
            Some(("KAGE__PERSONAS__WARMUP__VISITS__MAX", "7")),
            "personas.warmup: found a text, expected a section",
        ),
    ] {
        std::fs::write(&file, text).unwrap();
        let message = refused(Config::load(Some(&file), with(extra.as_slice())));
        assert!(message.starts_with(begins), "{text}: {message}");
        assert!(message.ends_with(&from_file), "{text}: {message}");
        assert!(!message.contains("hunter2"), "{text}: {message}");
    }
    // A section with nothing in it is none that was lost.
    std::fs::write(&file, "database:\n  # max_connections: 5\n").unwrap();
    let empty = Config::load(Some(&file), with(&[]));
    assert!(empty.is_ok(), "{empty:?}");

    for (name, value, says) in [
        (
            "KAGE__WEBHOOKS__ALLOWED_ORIGINS",
            "https://ops:hunter2@hooks.test",
            "webhooks.allowed_origins: found a text, expected a list",
        ),
        (
            "KAGE__URLS__TRAILING_SLASH",
            "hunter2",
            "urls.trailing_slash: found another name, expected one of `",
        ),
        (
            "KAGE__SERVER__BIND",
            "hunter2",
            "server.bind: invalid socket address syntax",
        ),
        (
            "KAGE__CACHE__MAX_TTL",
            "hunter2",
            "cache.max_ttl: found a text, expected a duration such as",
        ),
        (
            "KAGE__JOBS__MAX_ITEMS",
            "hunter2",
            "jobs.max_items: found a text, expected a whole number",
        ),
        (
            "KAGE__JOBS__MAX_ITEMS",
            "-4111",
            "jobs.max_items: found a number, expected a whole number",
        ),
        // Taken by the reading and refused by the checks after it.
        (
            "KAGE__SELFTEST__BROWSER__PAGES",
            "[{id=\"own\",kind=\"echo\",url=\"ops:hunter2@echo.test\"}]",
            "selftest.browser.pages[0]: the url is not an http(s) URL",
        ),
        (
            "KAGE__DATABASE__URL",
            "postgres://kage:12?hunter2@db/kage",
            "database.url: the parameter number 1 is not one",
        ),
    ] {
        let message = refused(Config::load(None, with(&[(name, value)])));
        assert!(message.starts_with(says), "{name}={value}: {message}");
        for given in ["hunter2", "4111"] {
            assert!(!message.contains(given), "{name}={value}: {message}");
        }
    }
}
