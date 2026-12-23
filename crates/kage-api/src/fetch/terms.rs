//! What a site's policy and the configuration make of a request's level and
//! of what it says about `robots.txt`, the response cache and extraction
//! (spec §14, §15, §25).
//!
//! [`request::plan`](super::request::plan) checks a request by itself.
//! What is checked here needs the site or the installation: whether the
//! level is at the site's floor and can be had at all, whether the
//! request's wish about `robots.txt` is one its policy allows, for how long
//! its result may be served from the cache and to whom, and the key the
//! cache knows it by.
//! Policies are reloaded while the server runs, so a request is settled
//! when it is accepted and again when it is worked.

use std::time::Duration;

use kage_core::cache::CacheKey;
use kage_core::config::Config;
use kage_core::domain::{Engine, Level};
use kage_core::ids::ApiKeyId;
use kage_core::policy::{EffectivePolicy, PolicySet};
use kage_scheduler::{CachePlan, Conflict, robots};
use serde_json::{Map, Value};

use super::request::{FetchRequest, Planned};
use crate::error::{ApiError, ApiResult, ErrorCode};

/// What a request may do with the response cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CacheUse {
    /// A fetch and an item of a batch: answered from the cache when it
    /// holds the page, and fills it.
    ReadAndFill,
    /// A page of a crawl: it is a visit every time (a page that is not
    /// open in the tab cannot be clicked from), and what it read is there
    /// for later fetches.
    Fill,
    /// A flow: a script in a browser, which the cache knows nothing of.
    Nothing,
}

/// The fields of a request that shape what its result holds besides the
/// address, the method, the body, the headers, the level and the include
/// set: what the browser waits for, what the persona does on the
/// page, how a screenshot and a PDF are made, which responses are kept,
/// what is extracted, the size limit, and the persona hints.
const SHAPING: [&str; 8] = [
    "wait",
    "behavior",
    "screenshot",
    "pdf",
    "xhr",
    "extract",
    "max_body_bytes",
    "persona",
];

/// Whether the level can be had for the site: at or above its floor, and
/// one this installation has.
///
/// `engines` are the engines the request accepts; empty for any.
///
/// # Errors
///
/// `level_below_policy` under the site's `min_level`, `level_unavailable`
/// for level 1 while no configured browser version has an http profile, or
/// none of an engine the request and the site's policy both allow (Chrome
/// 155 has none: ADR 0017).
pub(crate) fn check_level(
    level: Level,
    engines: &[Engine],
    policy: &EffectivePolicy,
    config: &Config,
    host: &str,
) -> ApiResult<()> {
    if !policy.admits(level) {
        return Err(ApiError::new(
            ErrorCode::LevelBelowPolicy,
            format!(
                "the policy for {host} asks for level {} at least, and this request is level \
                 {}: a request is never raised. Name level {} or higher",
                policy.min_level.number(),
                level.number(),
                policy.min_level.number()
            ),
        )
        .with("field", "level")
        .with("min_level", policy.min_level.number()));
    }
    if level != Level::Emulated {
        return Ok(());
    }
    let available = kage_http::level_one_engines(config);
    if available.is_empty() {
        return Err(ApiError::new(
            ErrorCode::LevelUnavailable,
            "level 1 is a persona's http client with its browser's verified wire fingerprint, \
             and no browser version this installation runs has one yet: name level 0 for a \
             plain client, or 2 or 3 for a browser",
        )
        .with("field", "level"));
    }
    let usable = available.iter().any(|engine| {
        (engines.is_empty() || engines.contains(engine)) && policy.allows_engine(*engine)
    });
    if !usable {
        let available: Vec<&str> = available.iter().map(|engine| engine.as_str()).collect();
        let names = available.join(", ");
        return Err(ApiError::new(
            ErrorCode::LevelUnavailable,
            format!(
                "level 1 is a persona's http client with its browser's verified wire \
                 fingerprint, and only {names} personas of this installation have one; this \
                 request and the policy for {host} allow none of them: allow {names}, or name \
                 level 0 for a plain client, or 2 or 3 for a browser"
            ),
        )
        .with("field", "level")
        .with("level_one_engines", available));
    }
    Ok(())
}

fn conflict(conflict: Conflict, host: &str) -> ApiError {
    let (code, detail) = match conflict {
        Conflict::Enforced => (
            ErrorCode::RobotsEnforced,
            format!(
                "the policy for {host} enforces its robots.txt, and a request cannot ask for \
                 less: leave robots out, or say enforce"
            ),
        ),
        Conflict::Ignored => (
            ErrorCode::RobotsIgnored,
            format!(
                "the policy for {host} never asks for its robots.txt, so nothing could be \
                 enforced: a reader does not ask for that file, and a request does not make \
                 Kage ask. Leave robots out, or have the operator set robots for the site"
            ),
        ),
    };
    ApiError::new(code, detail).with("field", "robots")
}

/// Settles what a planned request says about `robots.txt`, the cache and
/// extraction against the policy of its site and the configuration, and
/// completes its order with them.
///
/// # Errors
///
/// `robots_enforced` and `robots_ignored` when the request's wish and the
/// policy cannot both be had; `cache_ttl_too_long` when the request asks
/// for a longer life than results of the site may have; a validation
/// failure for a request in a session that names a cache lifetime.
pub(crate) fn settle(
    planned: &mut Planned,
    request: &FetchRequest,
    config: &Config,
    policies: &PolicySet,
    key: ApiKeyId,
    cache: CacheUse,
) -> ApiResult<()> {
    let host = planned
        .order
        .url
        .host_str()
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let policy = policies.domains.resolve(&host);

    check_level(planned.level, &planned.engines, &policy, config, &host).map_err(|refused| {
        // Where an engine that cannot send the request is the one the level
        // can be had with, that is what is wrong with it.
        match &planned.narrowed {
            Some(narrowed)
                if check_level(planned.level, &narrowed.accepted, &policy, config, &host)
                    .is_ok() =>
            {
                narrowed.refusal.clone()
            }
            _ => refused,
        }
    })?;
    robots::mode(policy.robots, planned.order.robots).map_err(|wish| conflict(wish, &host))?;

    if let Some(options) = planned.order.extract.as_mut() {
        options.thin_words = usize::try_from(config.extract.thin_words).unwrap_or(usize::MAX);
    }

    planned.order.cache = None;
    let asked = request.cache_ttl_s.map(Duration::from_secs);
    let ttl = policy
        .cache
        .ttl_for(asked, config.cache.max_ttl.get())
        .map_err(|longest| {
            ApiError::new(
                ErrorCode::CacheTtlTooLong,
                format!(
                    "cache_ttl_s is at most {} for {host}: results are not served for longer",
                    longest.as_secs()
                ),
            )
            .with("field", "cache_ttl_s")
            .with("maximum_s", longest.as_secs())
        })?;
    let Some(ttl) = ttl else {
        return Ok(());
    };
    if planned.session.is_some() {
        // What a session sees depends on its cookies. A request that asks
        // for the cache there is told; one that only inherits the policy's
        // default is fetched like any request of a session.
        if asked.is_some() {
            return Err(ApiError::field(
                "cache_ttl_s",
                "a request in a session is never answered from the cache and never fills it: \
                 what a session sees depends on its cookies. Leave cache_ttl_s out",
            ));
        }
        return Ok(());
    }
    if cache == CacheUse::Nothing {
        return Ok(());
    }

    let scope = (!policy.cache.shared).then_some(key);
    let written = serde_json::to_value(request).map_err(|error| ApiError::internal(&error))?;
    let options: Map<String, Value> = SHAPING
        .iter()
        .filter_map(|name| Some(((*name).to_owned(), written.get(name)?.clone())))
        .collect();
    let options = Value::Object(options);
    let include = planned.include.names();
    let order = &planned.order;
    let digest = CacheKey {
        url: &order.url,
        method: order.method.as_str(),
        body: order.body.as_deref(),
        request_kind: request.request_kind.as_str(),
        headers: &order.headers,
        level: order.level,
        include: &include,
        options: &options,
        scope,
    }
    // The address as a crawl normalizes it (the configuration's `urls`).
    .digest(&config.urls);
    planned.order.cache = Some(CachePlan {
        key: digest.key,
        url_key: digest.url_key,
        scope,
        ttl,
        read: cache == CacheUse::ReadAndFill,
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use kage_core::config::Config;
    use kage_core::ids::ApiKeyId;
    use kage_core::pacing::PacingProfiles;
    use kage_core::policy::{DomainPolicies, PolicySet};
    use kage_scheduler::{CachePlan, RobotsWish};
    use serde_json::{Value, json};

    use super::{CacheUse, settle};
    use crate::error::{ApiError, ErrorCode};
    use crate::fetch::request::{FetchRequest, Planned, plan};

    const HUMAN: &str = "
human:
  gap_ms: { dist: lognormal, median: 4500, p95: 15000, min: 1500 }
  burst_pages: { min: 4, max: 14 }
  burst_break_ms: { dist: lognormal, median: 60000, p95: 240000 }
  daily_cap_per_persona_per_domain: 300
  domain_concurrency: 3
  domain_rpm: 20
";

    const SIGNATURES: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../policies/block-signatures.yaml"
    ));

    const DOMAINS: &str = "
domains:
  floored.example: { min_level: 2 }
  enforced.example: { robots: enforce }
  reported.example: { robots: report }
  shared.example: { cache: { shared: true, max_ttl: 10m, ttl: 2m } }
  chromium.example: { engines: [chromium] }
";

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

    fn policies() -> PolicySet {
        PolicySet {
            domains: DomainPolicies::from_yaml(DOMAINS).unwrap(),
            pacing: PacingProfiles::from_yaml(HUMAN).unwrap(),
            signatures: kage_core::classifier::SignatureSet::from_yaml(SIGNATURES).unwrap(),
            consent: kage_core::policy::ConsentDialogs::default(),
        }
    }

    /// An installation whose chromium has an http profile, so that level 1
    /// can be had.
    const WITH_LEVEL_ONE: &[(&str, &str)] = &[("KAGE__ENGINES__CHROMIUM__BROWSER_MAJOR", "149")];

    /// A request settled; at level 3 unless the body names another.
    fn settled_in(
        mut body: Value,
        key: ApiKeyId,
        cache: CacheUse,
        config: &Config,
    ) -> Result<Planned, ApiError> {
        if body.get("level").is_none() {
            body["level"] = json!(3);
        }
        let request: FetchRequest = serde_json::from_value(body).unwrap();
        let policies = policies();
        let mut planned = plan(&request, &policies.pacing).unwrap();
        settle(&mut planned, &request, config, &policies, key, cache)?;
        Ok(planned)
    }

    fn settled_as(body: Value, key: ApiKeyId, cache: CacheUse) -> Result<Planned, ApiError> {
        settled_in(body, key, cache, &config(WITH_LEVEL_ONE))
    }

    fn settled(body: Value) -> Result<Planned, ApiError> {
        settled_as(body, ApiKeyId::new(), CacheUse::ReadAndFill)
    }

    fn plan_of(body: Value, key: ApiKeyId) -> CachePlan {
        settled_as(body, key, CacheUse::ReadAndFill)
            .unwrap()
            .order
            .cache
            .unwrap()
    }

    /// A script's request that Chrome's table takes and Firefox's does not,
    /// where no Chrome has level 1: what keeps Firefox from sending it is
    /// what is wrong, not the level.
    #[test]
    fn a_request_the_engine_with_level_one_cannot_send_is_told_why() {
        let shipped = config(&[
            ("KAGE__ENGINES__CHROMIUM__BROWSER_MAJOR", "155"),
            ("KAGE__ENGINES__FIREFOX__BROWSER_MAJOR", "156"),
        ]);
        let at_one =
            |body: Value| settled_in(body, ApiKeyId::new(), CacheUse::ReadAndFill, &shipped);
        let odd = |more: Value| {
            let mut body = json!({
                "url": "https://quiet.example/a", "level": 1, "request_kind": "xhr",
                "method": "POST", "body": "a",
                "headers": {
                    "Referer": "https://quiet.example/",
                    "Content-Type": "text/plain; charset=iso-8859-1; a=b",
                },
            });
            body.as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            at_one(body).unwrap_err()
        };
        for more in [
            json!({}),
            json!({ "persona": { "engines": ["firefox", "chromium"] } }),
        ] {
            let refused = odd(more.clone());
            assert_eq!(refused.code(), ErrorCode::HeaderNotPlaceable, "{more}");
            assert_eq!(refused.problem().extensions["header"], "Content-Type");
        }
        // Nor does it help a caller that takes no Firefox.
        for more in [
            json!({ "persona": { "engines": ["chromium"] } }),
            json!({ "url": "https://chromium.example/a",
                    "headers": { "Referer": "https://chromium.example/",
                                 "Content-Type": "text/plain; charset=iso-8859-1; a=b" } }),
        ] {
            assert_eq!(
                odd(more.clone()).code(),
                ErrorCode::LevelUnavailable,
                "{more}"
            );
        }
    }

    #[test]
    fn a_level_is_had_at_the_sites_floor_or_above_and_level_one_needs_a_profile() {
        let at = |host: &str, level: u64| {
            settled(json!({ "url": format!("https://{host}/a"), "level": level }))
        };
        for level in 0..=3 {
            assert!(at("quiet.example", level).is_ok(), "{level}");
        }
        // Under the floor: refused, never raised.
        for level in [0, 1] {
            let refused = at("www.floored.example", level).unwrap_err();
            assert_eq!(refused.code(), ErrorCode::LevelBelowPolicy, "{level}");
            let problem = refused.problem();
            assert_eq!(problem.extensions["field"], "level");
            assert_eq!(problem.extensions["min_level"], 2);
        }
        for level in [2, 3] {
            let planned = at("floored.example", level).unwrap();
            assert_eq!(u64::from(planned.level.number()), level);
        }
        // Level 1 in an installation whose browsers have no http profile.
        let refused = settled_in(
            json!({ "url": "https://quiet.example/a", "level": 1 }),
            ApiKeyId::new(),
            CacheUse::ReadAndFill,
            &config(&[("KAGE__ENGINES__CHROMIUM__BROWSER_MAJOR", "155")]),
        )
        .unwrap_err();
        assert_eq!(refused.code(), ErrorCode::LevelUnavailable);

        // The engines of this release: Firefox 156 has Kage's own profile,
        // Chrome 155 none (ADR 0017). Level 1 is had where a Firefox
        // persona may serve, and refused where only a Chrome one may.
        let shipped = config(&[
            ("KAGE__ENGINES__CHROMIUM__BROWSER_MAJOR", "155"),
            ("KAGE__ENGINES__FIREFOX__BROWSER_MAJOR", "156"),
        ]);
        let at_one =
            |body: Value| settled_in(body, ApiKeyId::new(), CacheUse::ReadAndFill, &shipped);
        for body in [
            json!({ "url": "https://quiet.example/a", "level": 1 }),
            json!({ "url": "https://quiet.example/a", "level": 1,
                    "persona": { "engines": ["firefox"] } }),
            json!({ "url": "https://quiet.example/a", "level": 1,
                    "persona": { "engines": ["chromium", "firefox"] } }),
        ] {
            assert!(at_one(body.clone()).is_ok(), "{body}");
        }
        for body in [
            json!({ "url": "https://quiet.example/a", "level": 1,
                    "persona": { "engines": ["chromium"] } }),
            json!({ "url": "https://chromium.example/a", "level": 1 }),
            json!({ "url": "https://chromium.example/a", "level": 1,
                    "persona": { "engines": ["firefox"] } }),
        ] {
            let refused = at_one(body.clone()).unwrap_err();
            assert_eq!(refused.code(), ErrorCode::LevelUnavailable, "{body}");
            let problem = refused.problem();
            assert_eq!(problem.extensions["field"], "level");
            assert_eq!(problem.extensions["level_one_engines"], json!(["firefox"]));
            assert!(
                problem.detail.contains("only firefox personas"),
                "{}",
                problem.detail
            );
        }
        // Chromium at level 2 is fine on the same site.
        assert!(
            at_one(json!({ "url": "https://chromium.example/a", "level": 2,
                           "persona": { "engines": ["chromium"] } }))
            .is_ok()
        );
        for level in [0, 2, 3] {
            let fine = settled_in(
                json!({ "url": "https://quiet.example/a", "level": level }),
                ApiKeyId::new(),
                CacheUse::ReadAndFill,
                &config(&[]),
            );
            assert!(fine.is_ok(), "{level}");
        }
    }

    #[test]
    fn a_wish_about_robots_txt_is_checked_against_the_sites_policy() {
        let robots = |host: &str, wish: &str| {
            settled(json!({ "url": format!("https://{host}/a"), "robots": wish }))
        };
        // Whatever the policy says is fine by a request that says nothing.
        for host in ["quiet.example", "reported.example", "enforced.example"] {
            let planned = settled(json!({ "url": format!("https://{host}/a") })).unwrap();
            assert_eq!(planned.order.robots, RobotsWish::Policy);
            assert!(robots(host, "policy").is_ok());
        }
        for (host, wish) in [
            ("quiet.example", "ignore"),
            ("quiet.example", "report"),
            ("reported.example", "ignore"),
            ("reported.example", "report"),
            ("reported.example", "enforce"),
            ("www.enforced.example", "enforce"),
        ] {
            assert!(robots(host, wish).is_ok(), "{host} {wish}");
        }
        assert_eq!(
            robots("reported.example", "enforce").unwrap().order.robots,
            RobotsWish::Enforce
        );
        // Less than the policy enforces, and what the policy never asks.
        for wish in ["ignore", "report"] {
            let refused = robots("www.enforced.example", wish).unwrap_err();
            assert_eq!(refused.code(), ErrorCode::RobotsEnforced);
            assert_eq!(refused.problem().extensions["field"], "robots");
        }
        let refused = robots("quiet.example", "enforce").unwrap_err();
        assert_eq!(refused.code(), ErrorCode::RobotsIgnored);
        assert_eq!(refused.problem().extensions["field"], "robots");
    }

    #[test]
    fn extraction_calls_thin_what_the_configuration_says() {
        let request: FetchRequest = serde_json::from_value(json!({
            "url": "https://quiet.example/a",
            "level": 3,
            "include": ["extract"],
            "extract": { "markdown": false },
        }))
        .unwrap();
        let policies = policies();
        let mut planned = plan(&request, &policies.pacing).unwrap();
        let config = config(&[("KAGE__EXTRACT__THIN_WORDS", "25")]);
        let key = ApiKeyId::new();
        settle(
            &mut planned,
            &request,
            &config,
            &policies,
            key,
            CacheUse::ReadAndFill,
        )
        .unwrap();
        let options = planned.order.extract.unwrap();
        assert_eq!(options.thin_words, 25);
        assert!(!options.markdown && options.links);
        // Nothing is extracted for a request that does not ask.
        assert!(
            settled(json!({ "url": "https://quiet.example/a" }))
                .unwrap()
                .order
                .extract
                .is_none()
        );
    }

    #[test]
    fn a_result_is_served_from_the_cache_for_as_long_as_asked_and_allowed() {
        let key = ApiKeyId::new();
        let url = "https://quiet.example/a?utm_source=x&b=1";
        // Nothing asked, no default: no cache.
        assert!(
            settled(json!({ "url": url }))
                .unwrap()
                .order
                .cache
                .is_none()
        );
        // Zero is never.
        assert!(
            settled(json!({ "url": url, "cache_ttl_s": 0 }))
                .unwrap()
                .order
                .cache
                .is_none()
        );
        // What is asked for: the key's own, read and filled.
        let plan = plan_of(json!({ "url": url, "cache_ttl_s": 600 }), key);
        assert_eq!(plan.ttl, Duration::from_mins(10));
        assert_eq!(plan.scope, Some(key));
        assert!(plan.read);
        assert_eq!(plan.key.len(), 64);
        // The address as a crawl normalizes it.
        assert_eq!(plan.url_key, "https://quiet.example/a?b=1");
        // Up to the bound and no further.
        assert!(settled(json!({ "url": url, "cache_ttl_s": 86_400 })).is_ok());
        let refused = settled(json!({ "url": url, "cache_ttl_s": 86_401 })).unwrap_err();
        assert_eq!(refused.code(), ErrorCode::CacheTtlTooLong);
        assert_eq!(refused.problem().extensions["field"], "cache_ttl_s");
        assert_eq!(refused.problem().extensions["maximum_s"], 86_400);

        // A site whose policy shares its pages, bounds them and has a
        // default: nobody's entry, the default for a request that says
        // nothing, never for one that says 0.
        let shared = "https://www.shared.example/a";
        let plan = plan_of(json!({ "url": shared }), key);
        assert_eq!((plan.scope, plan.ttl), (None, Duration::from_mins(2)));
        assert!(
            settled(json!({ "url": shared, "cache_ttl_s": 0 }))
                .unwrap()
                .order
                .cache
                .is_none()
        );
        assert_eq!(
            plan_of(json!({ "url": shared, "cache_ttl_s": 600 }), key).ttl,
            Duration::from_mins(10)
        );
        let refused = settled(json!({ "url": shared, "cache_ttl_s": 601 })).unwrap_err();
        assert_eq!(refused.problem().extensions["maximum_s"], 600);

        // A crawl's page fills and never reads; a flow has no part in it.
        let fill = settled_as(json!({ "url": shared }), key, CacheUse::Fill)
            .unwrap()
            .order
            .cache
            .unwrap();
        assert!(!fill.read);
        assert_eq!(fill.key, plan.key);
        assert!(
            settled_as(json!({ "url": shared }), key, CacheUse::Nothing)
                .unwrap()
                .order
                .cache
                .is_none()
        );
        // A session stays out of it: told when it asks, silently when it
        // only inherits the site's default.
        let refused =
            settled(json!({ "url": url, "session_id": "s1", "cache_ttl_s": 60 })).unwrap_err();
        assert_eq!(refused.code(), ErrorCode::ValidationFailed);
        assert_eq!(refused.problem().extensions["field"], "cache_ttl_s");
        assert!(
            settled(json!({ "url": shared, "session_id": "s1" }))
                .unwrap()
                .order
                .cache
                .is_none()
        );
        assert!(settled(json!({ "url": url, "session_id": "s1", "cache_ttl_s": 0 })).is_ok());
    }

    #[test]
    fn the_key_of_the_cache_is_what_changes_what_a_result_holds() {
        let key = ApiKeyId::new();
        let base = json!({ "url": "https://quiet.example/a?b=1", "cache_ttl_s": 600 });
        let with = |change: Value| {
            let mut body = base.clone();
            for (name, value) in change.as_object().unwrap() {
                body[name.as_str()] = value.clone();
            }
            plan_of(body, key).key
        };
        let plain = with(json!({}));

        // The same request is the same key, however it is spelled.
        for same in [
            json!({ "url": "https://QUIET.example/a?b=1#top" }),
            json!({ "url": "https://quiet.example/a?b=1&utm_campaign=x" }),
            json!({ "include": ["headers", "dom"] }),
            json!({ "level": 3, "method": "GET" }),
            // How long, how patiently and how politely is no part of it.
            json!({ "cache_ttl_s": 60 }),
            json!({ "timeout_ms": 20_000, "max_retries": 0 }),
            json!({ "pacing": { "profile": "human" } }),
            json!({ "robots": "report" }),
        ] {
            assert_eq!(with(same.clone()), plain, "{same}");
        }
        // What changes what the result holds is another key.
        let mut seen = vec![plain.clone()];
        for other in [
            json!({ "url": "https://quiet.example/a?b=2" }),
            json!({ "url": "http://quiet.example/a?b=1" }),
            json!({ "level": 2 }),
            json!({ "level": 1 }),
            json!({ "level": 0 }),
            json!({ "level": 1, "method": "HEAD" }),
            json!({ "level": 1, "headers": { "X-Api": "1" } }),
            json!({ "level": 0, "headers": { "X-Api": "1" } }),
            json!({ "level": 1, "method": "POST", "body": "a=1",
                    "headers": { "Content-Type": "text/plain" } }),
            json!({ "level": 1, "method": "POST", "body": "a=2",
                    "headers": { "Content-Type": "text/plain" } }),
            json!({ "include": ["dom"] }),
            json!({ "include": ["dom", "headers", "extract"] }),
            json!({ "include": ["dom", "headers", "extract"], "extract": { "links": false } }),
            json!({ "include": ["dom", "headers", "screenshot"] }),
            json!({ "include": ["dom", "headers", "screenshot"],
                    "screenshot": { "full_page": true } }),
            json!({ "wait": { "until": "network_idle" } }),
            json!({ "behavior": { "scroll_depth": 0.2 } }),
            json!({ "max_body_bytes": 1000 }),
            json!({ "persona": { "countries": ["DE"] } }),
            json!({ "persona": { "engines": ["firefox"] } }),
        ] {
            let key = with(other.clone());
            assert!(!seen.contains(&key), "{other}");
            seen.push(key);
        }
        // And whose it is: another API key has entries of its own, unless
        // the site's policy shares its pages.
        assert_ne!(plan_of(base.clone(), ApiKeyId::new()).key, plain);
        let shared = json!({ "url": "https://shared.example/a", "cache_ttl_s": 60 });
        assert_eq!(
            plan_of(shared.clone(), ApiKeyId::new()).key,
            plan_of(shared, key).key
        );
    }
}
