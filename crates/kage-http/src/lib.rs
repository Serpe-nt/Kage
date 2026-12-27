//! The http path (spec §9): fetching pages with wreq so that the request is
//! a browser's at every layer a server can see without running JavaScript.
//!
//! - [`aside`]: reading a large body off the async threads.
//! - [`asset_cache`]: what a client remembers of the assets it fetched,
//!   persisted per persona through `kage-store`.
//! - [`charset`]: how a body is read as text, by the encoding a browser
//!   would take for it (its byte order mark, its `Content-Type`, its
//!   `<meta>`, the fallback).
//! - [`profile`]: the emulation profiles wreq-util ships, and the mapping
//!   from a persona's engine, browser major and operating system to one of
//!   them (spec §6.1 step 4).
//! - [`client`]: the [`ClientFactory`], which keeps one [`HttpClient`] per
//!   profile and proxy, with that proxy's cookies.
//! - [`fetch`]: [`HttpClient::fetch`], a navigation with its redirects, the
//!   SSRF guard on every hop, the body cap and per-phase timing.
//! - [`headers`]: which headers a request carries and in which order, for
//!   each browser family, kind of request, scheme and HTTP version; and the
//!   denylist for callers.
//! - [`cookies`]: the cookie jar, with a browser's storage and sending
//!   rules, persisted through `kage-store`.
//! - [`site`]: origins, sites and the referrer policy.
//! - [`subresources`]: subresource emulation, off by default.
//! - [`echo`]: the fingerprint echo, a TLS server that reports the JA4, the
//!   HTTP/2 fingerprint and the header order of the requests it receives.
//! - [`selftest`]: the fingerprint self-test (spec §7.4), which compares what
//!   an echo saw with the values recorded per profile.
//! - `reuse`: how a request stays on the connection the one before it left.
//! - [`timing`]: how connection setup is split into tunnel and handshake.
//! - `preflight`: what a browser asks another origin before it sends a
//!   script's request there, and how long it remembers the answer.
//! - [`plain`]: the plain client of level 0 (spec §25): wreq untouched, a
//!   minimal header set of Kage's, no persona and no jar.
//!
//! Every request goes through the client's proxy. Nothing in this crate
//! connects anywhere directly, and nothing in it runs JavaScript or
//! pretends to.

#![forbid(unsafe_code)]

pub mod aside;
pub mod asset_cache;
mod asset_rules;
pub mod charset;
pub mod client;
mod coding;
pub mod content_type;
pub mod cookies;
pub mod echo;
pub mod error;
pub mod fetch;
mod firefox_date;
pub mod headers;
pub mod plain;
mod preflight;
pub mod profile;
mod reuse;
pub mod selftest;
pub mod site;
pub mod subresources;
pub mod timing;

pub use asset_cache::{
    AssetBackend, AssetBackendError, AssetCache, AssetOwner, DigestKey, StoreAssets,
};
pub use client::{ClientFactory, ClientSpec, HopResolver, HttpClient, HttpSettings};
pub use cookies::{
    CookieBackend, CookieBackendError, CookieJar, JarOwner, MemoryCookies, StoreCookies, StoredJar,
};
pub use error::{HttpError, Refusal, Stage};
pub use fetch::{
    FetchSpec, Fetched, Guard, Hop, HopRules, TextCache, carried_across_origins,
    carried_across_origins_plain, check_target_addresses,
};
pub use headers::{
    CallerHeaders, FORWARDING_HEADERS, HeaderError, IdentityOverride, RequestKind,
    plain_denied_reason,
};
pub use plain::{HopExits, PLAIN_ACCEPT, PLAIN_ACCEPT_ENCODING, PlainClient, PlainSpec};
pub use profile::{Family, ProfileChoice, ProfileError};
pub use subresources::SubresourceReport;

/// Name of this crate as recorded in its manifest.
pub const CRATE_NAME: &str = env!("CARGO_PKG_NAME");

/// The operator's own certificate authorities for the http path
/// (`http.ca_file`, F191), as PEM, when the configuration names a file:
/// [`ClientFactory::with_trust_anchor`] takes them, and the proxy
/// provider's API client adds them to its roots.
///
/// # Errors
///
/// A message that names the key when the file cannot be read or holds no
/// valid PEM certificate.
pub fn trust_anchor(config: &kage_core::config::HttpConfig) -> Result<Option<Vec<u8>>, String> {
    config
        .ca_file
        .as_deref()
        .map(|path| certificates("http.ca_file", path))
        .transpose()
}

/// The PEM certificates of the file that the configuration's `key` names.
fn certificates(key: &str, path: &std::path::Path) -> Result<Vec<u8>, String> {
    let pem = std::fs::read(path)
        .map_err(|error| format!("{key}: cannot read {}: {error}", path.display()))?;
    client::public_roots_and(&[&pem])
        .map_err(|_| format!("{key}: {} holds no valid PEM certificate", path.display()))?;
    Ok(pem)
}

/// Checks the parts of the configuration only this crate can judge: that
/// a browser major configured for an engine has an emulation profile (an
/// engine upgrade must not switch the http path off unnoticed), and that
/// the certificate authorities of the operator's echo and of the http path
/// can be read. `kage config check` calls it.
///
/// # Errors
///
/// The first problem, as a message that names the configuration key.
pub fn check_config(config: &kage_core::config::Config) -> Result<(), String> {
    profile::check_engine_majors(
        config.engines.chromium.browser_major,
        config.engines.firefox.browser_major,
    )?;
    trust_anchor(&config.http)?;
    if let Some(path) = &config.selftest.http.echo_ca_file {
        certificates("selftest.http.echo_ca_file", path)?;
    }
    Ok(())
}

/// The engines whose personas can be had at level 1 with this
/// configuration (spec §25): those whose configured browser major resolves
/// to an http profile. A request at level 1 that only an engine outside
/// this list may serve is refused (`level_unavailable`): a persona's http
/// client is a browser's wire fingerprint, and a version without a
/// verified profile has none.
pub fn level_one_engines(config: &kage_core::config::Config) -> Vec<kage_core::domain::Engine> {
    use kage_core::domain::{ClaimedOs, Engine};

    [
        (Engine::Chromium, config.engines.chromium.browser_major),
        (Engine::Firefox, config.engines.firefox.browser_major),
    ]
    .into_iter()
    .filter(|(engine, major)| {
        major.is_some_and(|major| profile::resolve(*engine, major, ClaimedOs::Windows).is_some())
    })
    .map(|(engine, _)| engine)
    .collect()
}

/// Whether level 1 can be had with this configuration at all: some engine
/// is in [`level_one_engines`].
pub fn level_one_available(config: &kage_core::config::Config) -> bool {
    !level_one_engines(config).is_empty()
}

/// What the http path can present as in this build and with this
/// configuration, for `kage config check`.
pub fn describe(config: &kage_core::config::Config) -> serde_json::Value {
    use kage_core::domain::{ClaimedOs, Engine};

    let engine = |engine: Engine, major: Option<u32>| {
        let profile = major
            .and_then(|major| profile::resolve(engine, major, ClaimedOs::Windows))
            .map(|resolved| resolved.choice.name().to_owned());
        serde_json::json!({
            "browser_major": major,
            // Whether its personas can be had at level 1.
            "level_one": profile.is_some(),
            // The profile its personas would get; null means browser-only.
            "profile": profile,
        })
    };
    serde_json::json!({
        "exact_profiles": {
            "chromium": profile::newest_major(Family::Chrome).as_slice(),
            "firefox": profile::newest_major(Family::Firefox).as_slice(),
        },
        // Profiles Kage builds itself for verified majors (ADR 0017).
        "own_profiles": profile::OWN_PROFILES
            .iter()
            .map(profile::OwnProfile::name)
            .collect::<Vec<_>>(),
        "verified_majors": profile::VERIFIED_MAJORS
            .iter()
            .map(|(engine, major)| format!("{engine}-{major}"))
            .collect::<Vec<_>>(),
        // Majors a capture proved the newest profile does not fit: their
        // personas are browser-only on purpose.
        "browser_only_majors": profile::BROWSER_ONLY_MAJORS
            .iter()
            .map(|(engine, major)| format!("{engine}-{major}"))
            .collect::<Vec<_>>(),
        "browser_captures": selftest::browser_captures().len(),
        "engines": {
            "chromium": engine(Engine::Chromium, config.engines.chromium.browser_major),
            "firefox": engine(Engine::Firefox, config.engines.firefox.browser_major),
        },
        "fingerprint_fixtures": selftest::fixtures().len(),
        // Whether a request may name level 1 (spec §25), and for which
        // engines' personas.
        "level_one": level_one_available(config),
        "level_one_engines": level_one_engines(config),
        // Whose echo a scheduled self-test would ask; none without the
        // operator's own.
        "scheduled_selftest": config.selftest.http.echo_url.is_some(),
    })
}

#[cfg(test)]
mod tests {
    use kage_core::config::Config;
    use kage_core::domain::Engine;

    use super::{
        CRATE_NAME, check_config, describe, level_one_available, level_one_engines, trust_anchor,
    };

    fn config(extra: &[(&str, &str)]) -> Config {
        let mut pairs = vec![
            ("KAGE__DATABASE__URL", "postgres://kage@localhost/kage"),
            ("KAGE__SIDECAR__TOKEN", "token"),
            (
                "KAGE__SECRETS__MASTER_KEY",
                "0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f",
            ),
        ];
        pairs.extend_from_slice(extra);
        Config::load(
            None,
            pairs
                .into_iter()
                .map(|(name, value)| (name.to_owned(), value.to_owned())),
        )
        .unwrap()
    }

    #[test]
    fn smoke() {
        assert_eq!(CRATE_NAME, "kage-http");
    }

    #[test]
    fn the_default_configuration_passes_and_describes_what_is_served() {
        let config = config(&[]);
        assert_eq!(check_config(&config), Ok(()));

        let described = describe(&config);
        assert_eq!(
            described["exact_profiles"],
            serde_json::json!({ "chromium": [149], "firefox": [151] })
        );
        assert_eq!(
            described["own_profiles"],
            serde_json::json!(["firefox_156"])
        );
        assert_eq!(
            described["verified_majors"],
            serde_json::json!(["firefox-156"])
        );
        assert!(described["engines"]["chromium"]["browser_major"].is_null());
        assert!(described["engines"]["chromium"]["profile"].is_null());
        assert_eq!(described["engines"]["chromium"]["level_one"], false);
        // wreq-util's newest two and Kage's own, on three systems.
        assert_eq!(described["fingerprint_fixtures"], 9);
        assert_eq!(described["scheduled_selftest"], false);
        // No major named: no level 1.
        assert_eq!(described["level_one"], false);
        assert_eq!(described["level_one_engines"], serde_json::json!([]));
    }

    #[test]
    fn level_one_needs_a_named_major_with_a_profile() {
        assert!(!level_one_available(&config(&[])));
        assert_eq!(level_one_engines(&config(&[])), []);
        // The shipped majors: Firefox 156 has Kage's own profile, Chrome
        // 155 none (ADR 0017).
        let shipped = config(&[
            ("KAGE__ENGINES__CHROMIUM__BROWSER_MAJOR", "155"),
            ("KAGE__ENGINES__FIREFOX__BROWSER_MAJOR", "156"),
        ]);
        assert!(level_one_available(&shipped));
        assert_eq!(level_one_engines(&shipped), [Engine::Firefox]);
        let described = describe(&shipped);
        assert_eq!(described["level_one"], true);
        assert_eq!(
            described["level_one_engines"],
            serde_json::json!(["firefox"])
        );
        assert_eq!(described["engines"]["firefox"]["level_one"], true);
        assert_eq!(described["engines"]["firefox"]["profile"], "firefox_156");
        assert_eq!(described["engines"]["chromium"]["level_one"], false);
        assert!(described["engines"]["chromium"]["profile"].is_null());
        // Chrome 155 alone: no level 1.
        let chrome = config(&[("KAGE__ENGINES__CHROMIUM__BROWSER_MAJOR", "155")]);
        assert!(!level_one_available(&chrome));
        // One engine with one is enough.
        for (key, major, engine) in [
            (
                "KAGE__ENGINES__CHROMIUM__BROWSER_MAJOR",
                "149",
                Engine::Chromium,
            ),
            (
                "KAGE__ENGINES__FIREFOX__BROWSER_MAJOR",
                "151",
                Engine::Firefox,
            ),
            (
                "KAGE__ENGINES__FIREFOX__BROWSER_MAJOR",
                "156",
                Engine::Firefox,
            ),
        ] {
            let config = config(&[(key, major)]);
            assert!(level_one_available(&config), "{key}");
            assert_eq!(level_one_engines(&config), [engine]);
            assert_eq!(describe(&config)["level_one"], true);
        }
        // Both.
        let both = config(&[
            ("KAGE__ENGINES__CHROMIUM__BROWSER_MAJOR", "149"),
            ("KAGE__ENGINES__FIREFOX__BROWSER_MAJOR", "156"),
        ]);
        assert_eq!(
            level_one_engines(&both),
            [Engine::Chromium, Engine::Firefox]
        );
    }

    #[test]
    fn a_configured_engine_major_must_have_a_profile() {
        let served = config(&[
            ("KAGE__ENGINES__CHROMIUM__BROWSER_MAJOR", "149"),
            ("KAGE__ENGINES__FIREFOX__BROWSER_MAJOR", "151"),
            (
                "KAGE__SELFTEST__HTTP__ECHO_URL",
                "https://echo.example.org/",
            ),
        ]);
        assert_eq!(check_config(&served), Ok(()));
        let described = describe(&served);
        assert_eq!(described["engines"]["chromium"]["profile"], "chrome_149");
        assert_eq!(described["engines"]["firefox"]["profile"], "firefox_151");
        assert_eq!(described["scheduled_selftest"], true);

        // The engines of this release: Chrome 155 (M4) and Camoufox 156
        // (the Camoufox 156 milestone). Chrome 155's capture proved that no
        // profile this build can make fits, so it is accepted and its
        // personas have no http path; Firefox 156 has Kage's own profile.
        let released = config(&[
            ("KAGE__ENGINES__CHROMIUM__BROWSER_MAJOR", "155"),
            ("KAGE__ENGINES__FIREFOX__BROWSER_MAJOR", "156"),
        ]);
        assert_eq!(check_config(&released), Ok(()));
        let described = describe(&released);
        assert_eq!(
            described["browser_only_majors"],
            serde_json::json!(["chromium-155"])
        );
        assert_eq!(described["browser_captures"], 2);
        assert!(described["engines"]["chromium"]["profile"].is_null());
        assert_eq!(described["engines"]["firefox"]["profile"], "firefox_156");
        assert_eq!(described["engines"]["firefox"]["browser_major"], 156);

        // The next majors: the check that makes a milestone record a
        // browser capture before it sets the key.
        for (key, major, name) in [
            (
                "KAGE__ENGINES__CHROMIUM__BROWSER_MAJOR",
                "156",
                "engines.chromium.browser_major",
            ),
            (
                "KAGE__ENGINES__FIREFOX__BROWSER_MAJOR",
                "157",
                "engines.firefox.browser_major",
            ),
        ] {
            let error = check_config(&config(&[(key, major)])).unwrap_err();
            assert!(error.starts_with(name), "{error}");
            assert!(error.contains(major), "{error}");
        }
    }

    #[test]
    fn the_echos_certificate_authority_must_be_readable_pem() {
        let missing = config(&[(
            "KAGE__SELFTEST__HTTP__ECHO_CA_FILE",
            "/nonexistent/kage-echo-ca.pem",
        )]);
        let error = check_config(&missing).unwrap_err();
        assert!(
            error.starts_with("selftest.http.echo_ca_file: cannot read"),
            "{error}"
        );

        let file = std::env::temp_dir().join(format!("kage-echo-ca-{}.pem", std::process::id()));
        let broken = config(&[("KAGE__SELFTEST__HTTP__ECHO_CA_FILE", file.to_str().unwrap())]);
        // The last two hold no certificate at all, which is no broken one.
        for text in [
            "-----BEGIN CERTIFICATE-----\nnot base64\n-----END CERTIFICATE-----\n",
            "no certificate here\n",
            "",
        ] {
            std::fs::write(&file, text).unwrap();
            let checked = check_config(&broken);
            std::fs::remove_file(&file).unwrap();
            let error = checked.unwrap_err();
            assert!(
                error.starts_with("selftest.http.echo_ca_file: ")
                    && error.contains("holds no valid PEM certificate"),
                "{text:?}: {error}"
            );
        }
    }

    /// `http.ca_file` (F191): none by default; a file that cannot be read
    /// or holds no certificate is refused by `kage config check` and by
    /// the server at its start; a readable one is handed over as it is.
    #[test]
    fn the_http_paths_certificate_authority_is_none_or_readable_pem() {
        assert_eq!(trust_anchor(&config(&[]).http), Ok(None));
        let missing = config(&[("KAGE__HTTP__CA_FILE", "/nonexistent/kage-ca.pem")]);
        let error = check_config(&missing).unwrap_err();
        assert!(error.starts_with("http.ca_file: cannot read"), "{error}");

        let file = std::env::temp_dir().join(format!("kage-http-ca-{}.pem", std::process::id()));
        std::fs::write(
            &file,
            "no certificate here
",
        )
        .unwrap();
        let broken = config(&[("KAGE__HTTP__CA_FILE", file.to_str().unwrap())]);
        let error = trust_anchor(&broken.http).unwrap_err();
        assert!(error.contains("holds no valid PEM certificate"), "{error}");

        let ca = rcgen::CertificateParams::new(Vec::<String>::new())
            .unwrap()
            .self_signed(&rcgen::KeyPair::generate().unwrap())
            .unwrap()
            .pem();
        std::fs::write(&file, &ca).unwrap();
        let good = config(&[("KAGE__HTTP__CA_FILE", file.to_str().unwrap())]);
        let read = trust_anchor(&good.http);
        let checked = check_config(&good);
        std::fs::remove_file(&file).unwrap();
        assert_eq!(read, Ok(Some(ca.into_bytes())));
        assert_eq!(checked, Ok(()));
    }
}
