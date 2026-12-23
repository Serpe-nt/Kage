//! Emulation profiles: which browser a client presents as at the TLS and
//! HTTP/2 layers, and the values it puts into its identity headers.
//!
//! A profile is named like `chrome_149`. Most come from wreq-util; a few
//! are Kage's own ([`OWN_PROFILES`], ADR 0017): a wreq-util profile of the
//! same family with what a capture of the real browser showed to differ
//! changed, for a browser major wreq-util has no profile for. The http
//! path supports desktop Chrome and Firefox only, because those are the two
//! browsers the sidecar engines run (spec §2).
//!
//! The profile supplies the TLS options, the HTTP/2 options and the
//! *values* of the identity headers (`User-Agent`, the `sec-ch-ua` triple,
//! `Accept`, `Accept-Encoding`). Which headers a request carries, and in
//! which order, is decided in [`crate::headers`], not by the profile.
//!
//! # The mapping from a persona to a profile (spec §6.1 step 4)
//!
//! [`resolve`] maps (engine, browser major, claimed OS) to a profile whose
//! major is exactly the engine's: a wreq-util profile of the current
//! generation, or Kage's own profile of a major a capture verified
//! ([`VERIFIED_MAJORS`]). Otherwise the answer is `None` and the persona is
//! browser-only (risk R7). The wreq-util part of the table is derived from
//! the profiles wreq-util enumerates, so it cannot drift from the pin; a
//! test fails when the pin moves and the newest profiles are no longer the
//! ones `docs/versions.md` records.

use std::borrow::Cow;
use std::fmt;

use kage_core::domain::{ClaimedOs, Engine};
use wreq::header::{ACCEPT, ACCEPT_ENCODING, HeaderValue, USER_AGENT};
use wreq::http2::{StreamDependency, StreamId};
use wreq_util::{Emulation, Platform, Profile};

/// The browser family a profile belongs to. It decides the header order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Family {
    /// Google Chrome.
    Chrome,
    /// Mozilla Firefox.
    Firefox,
}

impl Family {
    /// The family the engine's browser belongs to.
    pub const fn of_engine(engine: Engine) -> Self {
        match engine {
            Engine::Chromium => Self::Chrome,
            Engine::Firefox => Self::Firefox,
        }
    }

    /// The sidecar engine that runs this family.
    pub const fn engine(self) -> Engine {
        match self {
            Self::Chrome => Engine::Chromium,
            Self::Firefox => Engine::Firefox,
        }
    }

    /// The start of this family's profile names in wreq-util.
    pub const fn prefix(self) -> &'static str {
        match self {
            Self::Chrome => "chrome_",
            Self::Firefox => "firefox_",
        }
    }

    /// The family's name, as in a profile name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Chrome => "chrome",
            Self::Firefox => "firefox",
        }
    }
}

impl fmt::Display for Family {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Why a profile cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProfileError {
    /// The name is not a profile this build of wreq-util ships.
    #[error("unknown emulation profile {name:?}; this build knows: {known}")]
    Unknown {
        /// The name asked for.
        name: String,
        /// The Chrome and Firefox profiles this build knows.
        known: String,
    },
    /// The profile exists but is not desktop Chrome or Firefox.
    #[error(
        "emulation profile {0:?} is not a desktop Chrome or Firefox profile; the http path supports only those"
    )]
    Unsupported(String),
    /// The platform is not one a persona can claim.
    #[error("unknown platform {0:?}; use windows, macos or linux")]
    UnknownPlatform(String),
    /// The profile does not carry a header every browser sends.
    #[error("emulation profile {profile} carries no {header} header")]
    MissingHeader {
        /// The profile.
        profile: String,
        /// The header.
        header: &'static str,
    },
}

/// A profile Kage builds itself (ADR 0017): a wreq-util profile of the same
/// family, its base, with what the capture of the real browser
/// (`tests/fixtures/fingerprints/browser/<engine>-<major>.json`) showed to
/// differ changed, and its identity headers written for its own major.
///
/// Only what the public options of the pinned wreq can express is changed.
/// A difference they cannot express (a TLS extension or a signature
/// algorithm the pinned BoringSSL cannot send) leaves the major
/// browser-only ([`BROWSER_ONLY_MAJORS`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnProfile {
    /// The browser family.
    pub family: Family,
    /// The browser major it presents.
    pub major: u32,
    /// The wreq-util profile it is built on, of the same family: its HTTP/2
    /// options, its other TLS options and its header values.
    pub base: &'static str,
    /// The cipher suites the browser offers, in its order, in the names
    /// wreq's `TlsOptions::cipher_list` takes; `None` keeps the base's.
    pub cipher_list: Option<&'static str>,
    /// The key exchange groups the browser offers (`supported_groups`), in
    /// its order, in the names wreq's `TlsOptions::curves_list` takes;
    /// `None` keeps the base's.
    pub curves_list: Option<&'static str>,
    /// The weight field of the priority in each request's HTTP/2 `HEADERS`
    /// frame, as sent (one less than the weight it means), on no stream
    /// and not exclusive; `None` keeps the base's. The capture verifies the
    /// typed navigation's only (ADR 0017, known limits).
    pub headers_weight: Option<u8>,
}

impl OwnProfile {
    /// The profile's name: `firefox_156`.
    pub fn name(&self) -> String {
        format!("{}{}", self.family.prefix(), self.major)
    }
}

/// The cipher suites of Firefox 156, in the order it sends them: the list
/// of wreq-util's `firefox_151` without `TLS_ECDHE_ECDSA_WITH_AES_256_CBC_SHA`
/// (`c00a`) and `TLS_ECDHE_ECDSA_WITH_AES_128_CBC_SHA` (`c009`), which
/// Firefox no longer offers. The order is the one the capture of Camoufox
/// 156.0.1 records (`tls.ciphers`), not only the sorted set JA4 hashes.
pub const FIREFOX_156_CIPHERS: &str = "TLS_AES_128_GCM_SHA256:\
TLS_CHACHA20_POLY1305_SHA256:\
TLS_AES_256_GCM_SHA384:\
TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256:\
TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256:\
TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256:\
TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256:\
TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384:\
TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384:\
TLS_ECDHE_RSA_WITH_AES_128_CBC_SHA:\
TLS_ECDHE_RSA_WITH_AES_256_CBC_SHA:\
TLS_RSA_WITH_AES_128_GCM_SHA256:\
TLS_RSA_WITH_AES_256_GCM_SHA384:\
TLS_RSA_WITH_AES_128_CBC_SHA:\
TLS_RSA_WITH_AES_256_CBC_SHA";

/// The key exchange groups of Firefox 156 as the Camoufox 156.0.1 build
/// sends them: the list of wreq-util's `firefox_151` without `ffdhe2048`
/// (`0100`) and `ffdhe3072` (`0101`). JA4 does not hash the groups; the
/// capture's `tls.groups` records them.
pub const FIREFOX_156_GROUPS: &str = "X25519MLKEM768:X25519:P-256:P-384:P-521";

/// The profiles Kage builds itself (ADR 0017, D55). Each one's major is in
/// [`VERIFIED_MAJORS`], and its fixtures and its capture are compared in
/// the fingerprint gate.
///
/// - **`firefox_156`** (2026-12-21): Firefox 156, which the Camoufox
///   156.0.1 build of the Firefox engine is. `firefox_151` with Firefox
///   156's 15 cipher suites, its five key exchange groups (no finite
///   field groups) and the weight 42 (sent as 41) of a request's `HEADERS`
///   frame, where `firefox_151` sends 22; its extensions and their order
///   and content, signature algorithms, key shares, HTTP/2 settings and
///   navigation headers are the base's, and its `Accept-Language` follows
///   the rule of Firefox 147 and later ([`crate::headers::accept_language`]).
pub const OWN_PROFILES: &[OwnProfile] = &[OwnProfile {
    family: Family::Firefox,
    major: 156,
    base: "firefox_151",
    cipher_list: Some(FIREFOX_156_CIPHERS),
    curves_list: Some(FIREFOX_156_GROUPS),
    headers_weight: Some(41),
}];

/// Kage's own profile with this name, if there is one.
pub fn own_profile_named(name: &str) -> Option<&'static OwnProfile> {
    OWN_PROFILES.iter().find(|own| own.name() == name)
}

/// Kage's own profile of a family's major, if there is one.
pub fn own_profile(family: Family, major: u32) -> Option<&'static OwnProfile> {
    OWN_PROFILES
        .iter()
        .find(|own| own.family == family && own.major == major)
}

/// The name of every emulation profile this build of wreq-util ships.
/// Kage's own profiles ([`OWN_PROFILES`]) are not among them.
pub fn profile_names() -> Vec<String> {
    Profile::VARIANTS
        .iter()
        .filter_map(|profile| match serde_json::to_value(profile) {
            Ok(serde_json::Value::String(name)) => Some(name),
            _ => None,
        })
        .collect()
}

/// The family and browser major a profile name stands for: `chrome_149` is
/// Chrome 149. `None` for every other kind of name (Edge, Opera, Safari,
/// `OkHttp`, and the private-window and Android variants of Firefox).
pub fn family_and_major(name: &str) -> Option<(Family, u32)> {
    [Family::Chrome, Family::Firefox]
        .into_iter()
        .find_map(|family| {
            let digits = name.strip_prefix(family.prefix())?;
            // `parse` alone would accept a sign.
            (!digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()))
                .then(|| digits.parse().ok())
                .flatten()
                .map(|major| (family, major))
        })
}

/// The majors of a family that this build of wreq-util has a profile for,
/// in ascending order.
pub fn majors(family: Family) -> Vec<u32> {
    let mut majors: Vec<u32> = profile_names()
        .iter()
        .filter_map(|name| family_and_major(name))
        .filter(|(found, _)| *found == family)
        .map(|(_, major)| major)
        .collect();
    majors.sort_unstable();
    majors.dedup();
    majors
}

/// The newest major of a family that this build of wreq-util has a profile
/// for.
pub fn newest_major(family: Family) -> Option<u32> {
    majors(family).last().copied()
}

/// The operating system named in configuration: `windows`, `macos` or
/// `linux`.
///
/// # Errors
///
/// Fails for any other name.
pub fn os_named(name: &str) -> Result<ClaimedOs, ProfileError> {
    name.parse()
        .map_err(|_| ProfileError::UnknownPlatform(name.to_owned()))
}

const fn platform_of(os: ClaimedOs) -> Platform {
    match os {
        ClaimedOs::Windows => Platform::Windows,
        ClaimedOs::Macos => Platform::MacOS,
        ClaimedOs::Linux => Platform::Linux,
    }
}

/// A profile on one operating system, wreq-util's or Kage's own:
/// everything the TLS and HTTP/2 layers of a client are built from.
#[derive(Clone, PartialEq, Eq)]
pub struct ProfileChoice {
    name: String,
    /// The wreq-util profile; for Kage's own, its base.
    profile: Profile,
    /// Kage's own profile this is, if it is one.
    own: Option<&'static OwnProfile>,
    family: Family,
    major: u32,
    os: ClaimedOs,
}

impl fmt::Debug for ProfileChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProfileChoice")
            .field("name", &self.name)
            .field("os", &self.os.as_str())
            .finish_non_exhaustive()
    }
}

impl fmt::Display for ProfileChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} on {}", self.name, self.os)
    }
}

impl ProfileChoice {
    /// The profile with this name, for example `chrome_149` or Kage's own
    /// `firefox_156`, claiming `os`.
    ///
    /// # Errors
    ///
    /// Fails when neither this build of wreq-util nor Kage has such a
    /// profile (the error lists the Chrome and Firefox profiles there are),
    /// or when the profile is not desktop Chrome or Firefox.
    pub fn named(name: &str, os: ClaimedOs) -> Result<Self, ProfileError> {
        let unknown = || ProfileError::Unknown {
            name: name.to_owned(),
            known: profile_names()
                .into_iter()
                .filter(|known| family_and_major(known).is_some())
                .chain(OWN_PROFILES.iter().map(OwnProfile::name))
                .collect::<Vec<_>>()
                .join(", "),
        };
        let own = own_profile_named(name);
        let wreq_name = own.map_or(name, |own| own.base);
        let profile: Profile =
            serde_json::from_value(serde_json::Value::String(wreq_name.to_owned()))
                .map_err(|_| unknown())?;
        let (family, major) =
            family_and_major(name).ok_or_else(|| ProfileError::Unsupported(name.to_owned()))?;
        Ok(Self {
            name: name.to_owned(),
            profile,
            own,
            family,
            major,
            os,
        })
    }

    /// The profile's name, for example `chrome_149`, or `firefox_156` for
    /// Kage's own.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Kage's own profile this is; `None` for a wreq-util profile.
    pub const fn own(&self) -> Option<&'static OwnProfile> {
        self.own
    }

    /// The browser family.
    pub const fn family(&self) -> Family {
        self.family
    }

    /// The browser major the profile presents.
    pub const fn major(&self) -> u32 {
        self.major
    }

    /// The operating system the profile claims.
    pub const fn os(&self) -> ClaimedOs {
        self.os
    }

    /// The file-name stem of this choice's fingerprint fixture:
    /// `chrome_149-windows`.
    pub fn fixture_stem(&self) -> String {
        format!("{}-{}", self.name, self.os)
    }

    /// The wreq emulation: TLS options, HTTP/2 options and the profile's own
    /// default headers.
    pub(crate) fn emulation(&self) -> wreq::Emulation {
        let mut emulation = wreq::IntoEmulation::into_emulation(
            Emulation::builder()
                .profile(self.profile)
                .platform(platform_of(self.os))
                .build(),
        );
        self.adjust(&mut emulation);
        emulation
    }

    /// What a client's transport is built from: the TLS and HTTP/2 options
    /// without the profile's default headers, which `crate::headers`
    /// replaces.
    pub(crate) fn transport(&self) -> wreq::Emulation {
        let mut emulation = wreq::IntoEmulation::into_emulation(
            Emulation::builder()
                .profile(self.profile)
                .platform(platform_of(self.os))
                .headers(false)
                .build(),
        );
        self.adjust(&mut emulation);
        emulation
    }

    /// Turns the base's emulation into that of Kage's own profile: its TLS
    /// options, and its identity headers written for its own major. Nothing
    /// for a wreq-util profile.
    fn adjust(&self, emulation: &mut wreq::Emulation) {
        let Some(own) = self.own else {
            return;
        };
        if let Some(tls) = emulation.tls_options.as_mut() {
            if let Some(ciphers) = own.cipher_list {
                tls.cipher_list = Some(Cow::Borrowed(ciphers));
            }
            if let Some(groups) = own.curves_list {
                tls.curves_list = Some(Cow::Borrowed(groups));
            }
        }
        if let (Some(weight), Some(http2)) = (own.headers_weight, emulation.http2_options.as_mut())
        {
            http2.headers_stream_dependency =
                Some(StreamDependency::new(StreamId::zero(), weight, false));
        }
        let Some((_, base_major)) = family_and_major(own.base) else {
            return;
        };
        let user_agent = emulation
            .headers
            .get(USER_AGENT)
            .and_then(|value| value.to_str().ok())
            .map(|value| present_major(own.family, base_major, own.major, value))
            .and_then(|value| HeaderValue::from_str(&value).ok());
        // Only Firefox has a profile of Kage's own today. One for Chrome
        // would also write `sec-ch-ua` for its major (`chrome_brands`); the
        // gate compares every navigation header value with the capture.
        if let Some(user_agent) = user_agent {
            emulation.headers.insert(USER_AGENT, user_agent);
        }
    }

    /// The values this profile puts into its identity headers.
    ///
    /// # Errors
    ///
    /// Fails when the profile lacks a header every browser sends, which
    /// would mean wreq-util changed under the pin.
    pub fn base_headers(&self) -> Result<BaseHeaders, ProfileError> {
        let headers = self.emulation().headers;
        let required = |name: &'static str, value: Option<&HeaderValue>| {
            value.cloned().ok_or_else(|| ProfileError::MissingHeader {
                profile: self.name.clone(),
                header: name,
            })
        };
        let client_hints = match self.family {
            Family::Chrome => Some(ClientHints {
                brands: required("sec-ch-ua", headers.get("sec-ch-ua"))?,
                mobile: required("sec-ch-ua-mobile", headers.get("sec-ch-ua-mobile"))?,
                platform: required("sec-ch-ua-platform", headers.get("sec-ch-ua-platform"))?,
            }),
            Family::Firefox => None,
        };
        Ok(BaseHeaders {
            user_agent: required("user-agent", headers.get(USER_AGENT))?,
            client_hints,
            accept_document: required("accept", headers.get(ACCEPT))?,
            accept_encoding: required("accept-encoding", headers.get(ACCEPT_ENCODING))?,
        })
    }

    /// The profile's complete default header map, as wreq-util defines it.
    /// Used by tests that pin what the profile ships.
    #[cfg(test)]
    pub(crate) fn default_headers(&self) -> wreq::header::HeaderMap {
        self.emulation().headers
    }
}

/// Chrome's low-entropy client hints, sent with every request to a
/// trustworthy origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientHints {
    /// `sec-ch-ua`: the brand list.
    pub brands: HeaderValue,
    /// `sec-ch-ua-mobile`.
    pub mobile: HeaderValue,
    /// `sec-ch-ua-platform`.
    pub platform: HeaderValue,
}

/// The identity values a profile supplies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaseHeaders {
    /// `User-Agent`.
    pub user_agent: HeaderValue,
    /// The `sec-ch-ua` triple; `None` for Firefox, which sends none.
    pub client_hints: Option<ClientHints>,
    /// `Accept` of a document navigation.
    pub accept_document: HeaderValue,
    /// `Accept-Encoding` toward a trustworthy origin.
    pub accept_encoding: HeaderValue,
}

/// One row of the mapping table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MappingRow {
    /// The persona's engine.
    pub engine: Engine,
    /// The major of the engine's bundled browser.
    pub browser_major: u32,
    /// The operating system the persona claims.
    pub os: ClaimedOs,
    /// The wreq-util profile.
    pub profile: String,
}

/// The operating systems a persona can claim.
pub const CLAIMED_OSES: [ClaimedOs; 3] = [ClaimedOs::Windows, ClaimedOs::Macos, ClaimedOs::Linux];

/// How many of a family's newest majors the mapping covers.
///
/// The header tables in `crate::headers` describe the current generation of
/// each browser (Chrome since 132 and Firefox since 135 share one TLS and
/// HTTP/2 configuration and one header set in wreq-util). A browser updates
/// itself, so an engine never bundles a major far behind the newest
/// profile; older profiles are left out rather than mapped to tables that
/// were not written for them.
pub const MAPPED_MAJORS: usize = 8;

/// The majors of a family the mapping covers: its newest
/// [`MAPPED_MAJORS`], in ascending order.
pub fn mapped_majors(family: Family) -> Vec<u32> {
    let all = majors(family);
    all[all.len().saturating_sub(MAPPED_MAJORS)..].to_vec()
}

/// The majors of a family Kage serves with a profile of its own: the
/// verified majors ([`VERIFIED_MAJORS`]), in ascending order.
pub fn own_majors(family: Family) -> Vec<u32> {
    let mut majors: Vec<u32> = VERIFIED_MAJORS
        .iter()
        .filter(|(engine, _)| Family::of_engine(*engine) == family)
        .map(|(_, major)| *major)
        .collect();
    majors.sort_unstable();
    majors
}

/// The whole table of exact matches (spec §6.1 step 4): every (engine,
/// major, OS) this build has a profile of exactly that major for, from
/// wreq-util ([`mapped_majors`]) or of Kage's own ([`own_majors`]). Each row
/// has a fingerprint fixture.
pub fn mapping_table() -> Vec<MappingRow> {
    let mut rows = Vec::new();
    for family in [Family::Chrome, Family::Firefox] {
        for major in mapped_majors(family).into_iter().chain(own_majors(family)) {
            for os in CLAIMED_OSES {
                rows.push(MappingRow {
                    engine: family.engine(),
                    browser_major: major,
                    os,
                    profile: format!("{}{major}", family.prefix()),
                });
            }
        }
    }
    rows
}

/// Browser majors beyond wreq-util's newest profile that Kage serves with a
/// profile of its own ([`OWN_PROFILES`]), because a capture from the real
/// browser proved that profile equal to it on the wire.
///
/// Each major here has its capture,
/// `tests/fixtures/fingerprints/browser/<engine>-<major>.json`, recorded
/// from the engine against the fingerprint echo, and the fingerprint gate
/// compares it with what the http path sends for the major: the JA4, the
/// cipher suites, extensions, groups and signature algorithms in the order
/// sent (where the capture records them), the Akamai string, and the names,
/// order and values of a typed navigation's headers. A major listed here
/// without an equal capture fails the gate.
///
/// - **Firefox 156** (2026-12-21, ADR 0017, D55): `firefox_156`, recorded
///   from Camoufox 156.0.1-beta.39, which is built from Firefox 156.0.1.
///   JA4 `t13d1517h2_8daaf6152771_3cbfd9057e0d`.
pub const VERIFIED_MAJORS: &[(Engine, u32)] = &[(Engine::Firefox, 156)];

/// The first published releases that would let Kage build a Chrome 155
/// profile: Chrome 155's signature algorithms and its trust anchors
/// extension, which nothing on crates.io can send today (ADR 0017).
pub const CHROME_155_NEEDS: &str = "a btls release after 0.5.6 whose BoringSSL sends the ML-DSA \
     signature algorithms and binds SSL_set1_requested_trust_anchors, and a wreq release whose \
     TlsOptions has trust_anchors";

/// Browser majors whose capture proved that no profile this build can make
/// looks like that browser on the wire, so its personas are browser-only
/// (risk R7) until one can.
///
/// Listing a major here is a recorded decision, not an oversight:
/// [`check_engine_majors`] accepts it as the engine's configured major
/// (the http path is then off for that engine, knowingly), and a test
/// compares the capture with the newest profile presenting that major and
/// fails when they have become equal.
///
/// - **Chrome 155** (M4, 2026-10-09; reason restated 2026-12-21, ADR 0017).
///   Real Chrome 155.0.8059.39 sends JA4
///   `t13d1517h2_8daaf6152771_cb7bf5808d99`, the profile `chrome_149` sends
///   `t13d1516h2_8daaf6152771_d8a2da3f94cd`: Chrome 155 has one more
///   extension (`ca34`, trust anchor identifiers) and three more signature
///   algorithms (`0904`, `0905`, `0906`, ML-DSA). No published BoringSSL
///   binding can send them: the BoringSSL of btls 0.5.6, the newest on
///   crates.io, refuses the ML-DSA code points, and neither btls 0.5.6 nor
///   any published wreq (0.16.5 is the newest) can ask for the trust
///   anchors extension. Kage's own Chrome profile waits for
///   [`CHROME_155_NEEDS`]; a richer capture of Chrome 155 that records the
///   `ca34` payload is needed then too. The HTTP/2 fingerprint and the
///   names and order of the navigation headers are equal; the value of
///   `accept` differs (`image/jxl` is new).
pub const BROWSER_ONLY_MAJORS: &[(Engine, u32)] = &[(Engine::Chromium, 155)];

/// Chrome's `sec-ch-ua` brand list for a major version.
///
/// The list holds the browser, the engine and one made-up brand. Chromium
/// derives the made-up brand's name, its version and the order of the three
/// from the major version alone, so that servers cannot learn to expect one
/// fixed string. This is the same computation.
pub fn chrome_brands(major: u32) -> String {
    const ORDERS: [[usize; 3]; 6] = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    const SEPARATORS: [char; 11] = [' ', '(', ':', '-', '.', '/', ')', ';', '=', '?', '_'];
    const VERSIONS: [&str; 3] = ["8", "99", "24"];
    let seed = usize::try_from(major).unwrap_or(0);
    let made_up = format!(
        "\"Not{}A{}Brand\";v=\"{}\"",
        SEPARATORS[seed % SEPARATORS.len()],
        SEPARATORS[(seed + 1) % SEPARATORS.len()],
        VERSIONS[seed % VERSIONS.len()]
    );
    let order = ORDERS[seed % ORDERS.len()];
    let mut list = [String::new(), String::new(), String::new()];
    list[order[0]] = made_up;
    list[order[1]] = format!("\"Chromium\";v=\"{major}\"");
    list[order[2]] = format!("\"Google Chrome\";v=\"{major}\"");
    list.join(", ")
}

/// A profile for a persona, with the identity values that go with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedProfile {
    /// The wreq-util profile: the TLS and HTTP/2 fingerprint.
    pub choice: ProfileChoice,
    /// The browser major the client presents in `User-Agent` and
    /// `sec-ch-ua`: the engine's.
    pub browser_major: u32,
    /// The `User-Agent` for [`Self::browser_major`] when the profile's own
    /// is for another major; `None` for an exact match.
    pub user_agent: Option<String>,
    /// The `sec-ch-ua` brand list, likewise; always `None` for Firefox.
    pub client_hint_brands: Option<String>,
}

impl ResolvedProfile {
    /// Whether the profile's major is the engine's, as opposed to a
    /// profile derived for a verified newer major.
    pub const fn is_exact(&self) -> bool {
        self.choice.major() == self.browser_major
    }
}

/// The profile for a persona (spec §6.1 step 4).
///
/// 1. An exact match: the wreq-util profile whose major is the engine's,
///    when it is of the current generation ([`mapped_majors`]).
/// 2. Kage's own profile of the engine's major, only for a major in
///    [`VERIFIED_MAJORS`] ([`OWN_PROFILES`], ADR 0017).
/// 3. Otherwise `None`: the persona is browser-only (risk R7) and the alert
///    `http_profile_missing` is raised.
pub fn resolve(engine: Engine, browser_major: u32, os: ClaimedOs) -> Option<ResolvedProfile> {
    let family = Family::of_engine(engine);
    let served = mapped_majors(family).contains(&browser_major)
        || (VERIFIED_MAJORS.contains(&(engine, browser_major))
            && own_profile(family, browser_major).is_some());
    if !served {
        return None;
    }
    let name = format!("{}{browser_major}", family.prefix());
    Some(ResolvedProfile {
        choice: ProfileChoice::named(&name, os).ok()?,
        browser_major,
        user_agent: None,
        client_hint_brands: None,
    })
}

/// A `User-Agent` of a family's browser at major `from` rewritten for major
/// `to`. Unchanged when it does not name `from` the way that browser does.
fn present_major(family: Family, from: u32, to: u32, user_agent: &str) -> String {
    match family {
        Family::Chrome => user_agent.replace(
            &format!("Chrome/{from}.0.0.0"),
            &format!("Chrome/{to}.0.0.0"),
        ),
        Family::Firefox => user_agent
            .replace(&format!("rv:{from}.0"), &format!("rv:{to}.0"))
            .replace(&format!("Firefox/{from}.0"), &format!("Firefox/{to}.0")),
    }
}

/// The newest wreq-util profile of a family presenting as a newer major,
/// with only `User-Agent` and `sec-ch-ua` written for that major. No
/// persona is served this way ([`resolve`] serves Kage's own profiles); it
/// is what the fingerprint gate compares a browser-only major's capture
/// with, to notice the day the newest profile alone would fit.
pub fn derive(family: Family, browser_major: u32, os: ClaimedOs) -> Option<ResolvedProfile> {
    let newest = newest_major(family)?;
    if browser_major <= newest {
        return None;
    }
    let choice = ProfileChoice::named(&format!("{}{newest}", family.prefix()), os).ok()?;
    let own = choice.base_headers().ok()?.user_agent;
    let own = own.to_str().ok()?;
    let user_agent = present_major(family, newest, browser_major, own);
    let client_hint_brands = match family {
        Family::Chrome => Some(chrome_brands(browser_major)),
        Family::Firefox => None,
    };
    // The profile's own string must have held the version to replace.
    (user_agent != own).then_some(ResolvedProfile {
        choice,
        browser_major,
        user_agent: Some(user_agent),
        client_hint_brands,
    })
}

/// Checks that the browser majors the configuration names for the engines
/// resolve to a profile on every operating system. An engine upgrade must
/// not switch the http path off unnoticed: `kage config check` fails, and
/// the milestone that moves the major records the capture that unlocks it.
///
/// # Errors
///
/// A message naming the configuration key and what this build can serve.
pub fn check_engine_majors(chromium: Option<u32>, firefox: Option<u32>) -> Result<(), String> {
    for (engine, major) in [(Engine::Chromium, chromium), (Engine::Firefox, firefox)] {
        let Some(major) = major else {
            continue;
        };
        let family = Family::of_engine(engine);
        if BROWSER_ONLY_MAJORS.contains(&(engine, major)) {
            // A capture proved that no profile fits: the engine is
            // browser-only on purpose.
            continue;
        }
        if CLAIMED_OSES
            .iter()
            .all(|os| resolve(engine, major, *os).is_some())
        {
            continue;
        }
        let exact = mapped_majors(family)
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        let verified = VERIFIED_MAJORS
            .iter()
            .filter(|(verified, _)| *verified == engine)
            .map(|(_, major)| major.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!(
            "engines.{engine}.browser_major: there is no emulation profile for {family} {major}. \
             This build has exact profiles for {exact} and verified captures for [{verified}]. \
             The http path would be off for every {engine} persona: record the browser capture \
             that verifies {major} (docs/runbooks/fingerprint-echo.md) or unset the key"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use kage_core::domain::{ClaimedOs, Engine};

    use super::{
        BROWSER_ONLY_MAJORS, CHROME_155_NEEDS, CLAIMED_OSES, FIREFOX_156_CIPHERS,
        FIREFOX_156_GROUPS, Family, MAPPED_MAJORS, OWN_PROFILES, ProfileChoice, ProfileError,
        StreamDependency, StreamId, VERIFIED_MAJORS, check_engine_majors, chrome_brands, derive,
        family_and_major, majors, mapped_majors, mapping_table, newest_major, os_named, own_majors,
        own_profile, own_profile_named, platform_of, present_major, profile_names, resolve,
    };
    use wreq_util::{Emulation, Profile};

    /// The newest profiles of wreq-util 0.2.0, as `docs/versions.md` records
    /// them. When the pin moves, this test fails until both are updated.
    const NEWEST_CHROME: u32 = 149;
    const NEWEST_FIREFOX: u32 = 151;

    #[test]
    fn the_enumeration_matches_the_pin_recorded_in_versions_md() {
        let names = profile_names();
        assert!(names.len() > 100, "{} profiles", names.len());

        assert_eq!(
            newest_major(Family::Chrome),
            Some(NEWEST_CHROME),
            "wreq-util's newest Chrome profile changed: update docs/versions.md, the default of \
             proxies.health.profile, the fingerprint fixtures and this constant together"
        );
        assert_eq!(
            newest_major(Family::Firefox),
            Some(NEWEST_FIREFOX),
            "wreq-util's newest Firefox profile changed: update docs/versions.md, the \
             fingerprint fixtures and this constant together"
        );
        // Gaps are real: wreq-util does not ship every major.
        assert!(majors(Family::Chrome).contains(&143));
        assert!(!majors(Family::Chrome).contains(&150));
        assert!(!majors(Family::Firefox).contains(&152));
        assert!(!majors(Family::Firefox).contains(&141));
        assert_eq!(
            mapped_majors(Family::Chrome),
            [142, 143, 144, 145, 146, 147, 148, 149]
        );
        assert_eq!(
            mapped_majors(Family::Firefox),
            [144, 145, 146, 147, 148, 149, 150, 151]
        );
    }

    #[test]
    fn only_desktop_chrome_and_firefox_names_have_a_family() {
        assert_eq!(family_and_major("chrome_149"), Some((Family::Chrome, 149)));
        assert_eq!(
            family_and_major("firefox_151"),
            Some((Family::Firefox, 151))
        );
        for name in [
            "edge_148",
            "opera_131",
            "safari_26.4",
            "okhttp_5",
            "firefox_private_136",
            "firefox_android_135",
            "chrome_",
            "chrome_+149",
            "chrome_149a",
            "chromium_149",
            "",
        ] {
            assert_eq!(family_and_major(name), None, "{name}");
        }
        // Every name wreq-util ships is either one of ours or clearly not.
        let ours = profile_names()
            .iter()
            .filter(|name| family_and_major(name).is_some())
            .count();
        assert_eq!(
            ours,
            majors(Family::Chrome).len() + majors(Family::Firefox).len()
        );
    }

    /// The enumeration test of the plan: every row of the mapping table
    /// resolves to a profile wreq-util really ships, and that profile claims
    /// the browser, the major and the operating system the row says.
    #[test]
    fn every_row_of_the_mapping_table_resolves_and_claims_what_it_says() {
        let table = mapping_table();
        assert_eq!(table.len(), (MAPPED_MAJORS * 2 + OWN_PROFILES.len()) * 3);
        let shipped = profile_names();

        for row in &table {
            assert!(
                shipped.contains(&row.profile) || own_profile_named(&row.profile).is_some(),
                "{row:?}: neither wreq-util nor Kage has such a profile"
            );
            let resolved = resolve(row.engine, row.browser_major, row.os)
                .unwrap_or_else(|| panic!("{row:?} does not resolve"));
            assert!(resolved.is_exact());
            assert_eq!(resolved.user_agent, None);
            assert_eq!(resolved.client_hint_brands, None);
            let choice = &resolved.choice;
            assert_eq!(choice.name(), row.profile);
            assert_eq!(choice.major(), row.browser_major);
            assert_eq!(choice.os(), row.os);
            assert_eq!(choice.family().engine(), row.engine);

            let base = choice.base_headers().unwrap();
            let user_agent = base.user_agent.to_str().unwrap();
            let os_token = match row.os {
                ClaimedOs::Windows => "Windows NT 10.0; Win64; x64",
                ClaimedOs::Macos => "Macintosh; Intel Mac OS X 10",
                ClaimedOs::Linux => "X11; ",
            };
            assert!(user_agent.contains(os_token), "{row:?}: {user_agent}");
            let version_token = match row.engine {
                Engine::Chromium => format!("Chrome/{}.0.0.0 Safari/537.36", row.browser_major),
                Engine::Firefox => format!("Firefox/{}.0", row.browser_major),
            };
            assert!(
                user_agent.ends_with(&version_token),
                "{row:?}: {user_agent}"
            );

            match (row.engine, &base.client_hints) {
                (Engine::Chromium, Some(hints)) => {
                    // Chromium's own computation gives the profile's list.
                    assert_eq!(
                        hints.brands.to_str().unwrap(),
                        chrome_brands(row.browser_major),
                        "{row:?}"
                    );
                    assert_eq!(hints.mobile, "?0");
                    let platform = match row.os {
                        ClaimedOs::Windows => "\"Windows\"",
                        ClaimedOs::Macos => "\"macOS\"",
                        ClaimedOs::Linux => "\"Linux\"",
                    };
                    assert_eq!(hints.platform, platform, "{row:?}");
                }
                (Engine::Firefox, None) => {}
                other => panic!("{row:?}: unexpected client hints {other:?}"),
            }
            assert!(
                base.accept_document
                    .to_str()
                    .unwrap()
                    .starts_with("text/html,application/xhtml+xml,application/xml;q=0.9,")
            );
            // Recorded with `emulation-compression` on (docs/versions.md).
            assert_eq!(base.accept_encoding, "gzip, deflate, br, zstd", "{row:?}");
        }
    }

    /// The header tables were written against one set of profile headers.
    /// Every mapped profile must carry exactly that set, or it belongs to
    /// another generation and must not be mapped.
    #[test]
    fn every_mapped_profile_is_of_the_generation_the_header_tables_describe() {
        let names = |choice: &ProfileChoice| -> Vec<String> {
            choice
                .default_headers()
                .keys()
                .map(|name| name.as_str().to_owned())
                .collect()
        };
        for family in [Family::Chrome, Family::Firefox] {
            let newest = ProfileChoice::named(
                &format!("{}{}", family.prefix(), newest_major(family).unwrap()),
                ClaimedOs::Windows,
            )
            .unwrap();
            for major in mapped_majors(family) {
                for os in CLAIMED_OSES {
                    let choice =
                        ProfileChoice::named(&format!("{}{major}", family.prefix()), os).unwrap();
                    assert_eq!(names(&choice), names(&newest), "{choice}");
                }
            }
        }

        let chrome = ProfileChoice::named("chrome_149", ClaimedOs::Windows).unwrap();
        assert_eq!(
            names(&chrome),
            [
                "sec-ch-ua",
                "sec-ch-ua-mobile",
                "sec-ch-ua-platform",
                "upgrade-insecure-requests",
                "user-agent",
                "accept",
                "sec-fetch-site",
                "sec-fetch-mode",
                "sec-fetch-user",
                "sec-fetch-dest",
                "accept-encoding",
                "accept-language",
                "priority",
            ]
        );
        let firefox = ProfileChoice::named("firefox_151", ClaimedOs::Windows).unwrap();
        assert_eq!(
            names(&firefox),
            [
                "user-agent",
                "accept",
                "accept-language",
                "accept-encoding",
                "upgrade-insecure-requests",
                "sec-fetch-dest",
                "sec-fetch-mode",
                "sec-fetch-site",
                "sec-fetch-user",
                "priority",
                "te",
            ]
        );
        // The transport of a client carries none of them.
        assert!(chrome.transport().headers.is_empty());
        assert!(firefox.transport().headers.is_empty());

        // Kage's own profiles carry their base's set, in its order.
        for own in OWN_PROFILES {
            let base = ProfileChoice::named(own.base, ClaimedOs::Windows).unwrap();
            let choice = ProfileChoice::named(&own.name(), ClaimedOs::Windows).unwrap();
            assert_eq!(names(&choice), names(&base), "{choice}");
            assert!(choice.transport().headers.is_empty());
        }
    }

    /// The IANA code point of a cipher suite or group as BoringSSL names
    /// it, in the capture's hex.
    fn code_point(name: &str) -> &'static str {
        match name {
            "TLS_AES_128_GCM_SHA256" => "1301",
            "TLS_AES_256_GCM_SHA384" => "1302",
            "TLS_CHACHA20_POLY1305_SHA256" => "1303",
            "TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256" => "c02b",
            "TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256" => "c02f",
            "TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256" => "cca9",
            "TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256" => "cca8",
            "TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384" => "c02c",
            "TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384" => "c030",
            "TLS_ECDHE_ECDSA_WITH_AES_128_CBC_SHA" => "c009",
            "TLS_ECDHE_ECDSA_WITH_AES_256_CBC_SHA" => "c00a",
            "TLS_ECDHE_RSA_WITH_AES_128_CBC_SHA" => "c013",
            "TLS_ECDHE_RSA_WITH_AES_256_CBC_SHA" => "c014",
            "TLS_RSA_WITH_AES_128_GCM_SHA256" => "009c",
            "TLS_RSA_WITH_AES_256_GCM_SHA384" => "009d",
            "TLS_RSA_WITH_AES_128_CBC_SHA" => "002f",
            "TLS_RSA_WITH_AES_256_CBC_SHA" => "0035",
            "X25519MLKEM768" => "11ec",
            "X25519" => "001d",
            "P-256" => "0017",
            "P-384" => "0018",
            "P-521" => "0019",
            "ffdhe2048" => "0100",
            "ffdhe3072" => "0101",
            other => panic!("no code point known for {other}"),
        }
    }

    /// The wreq-util profiles that send the GREASE `encrypted_client_hello`
    /// without GREASE (RFC 8701), whose payload Kage's BoringSSL pads to
    /// 240 bytes, NSS's length for most connections (ADR 0022); all of them
    /// are Firefox's.
    const PADDED_ECH_PROFILES: &[&str] = &[
        "firefox_128",
        "firefox_133",
        "firefox_135",
        "firefox_private_135",
        "firefox_android_135",
        "firefox_136",
        "firefox_private_136",
        "firefox_139",
        "firefox_142",
        "firefox_143",
        "firefox_144",
        "firefox_145",
        "firefox_146",
        "firefox_147",
        "firefox_148",
        "firefox_149",
        "firefox_150",
        "firefox_151",
    ];

    /// ADR 0022: Kage's patch keys the padding on a context that sends ECH
    /// GREASE without GREASE, which is NSS's way and Firefox's among
    /// wreq-util's profiles. A wreq-util whose other profiles did the same
    /// would have their payload padded too; this list fails first.
    #[test]
    fn only_firefox_profiles_send_ech_grease_without_grease() {
        let mut padded = Vec::new();
        for profile in Profile::VARIANTS {
            let Ok(serde_json::Value::String(name)) = serde_json::to_value(profile) else {
                panic!("a profile without a name");
            };
            let sends = |os| {
                let emulation = wreq::IntoEmulation::into_emulation(
                    Emulation::builder()
                        .profile(*profile)
                        .platform(platform_of(os))
                        .build(),
                );
                emulation
                    .tls_options
                    .is_some_and(|tls| tls.enable_ech_grease && tls.grease_enabled != Some(true))
            };
            let on: Vec<bool> = CLAIMED_OSES.into_iter().map(sends).collect();
            assert!(on.iter().all(|&each| each == on[0]), "{name}: {on:?}");
            if on[0] {
                padded.push(name);
            }
        }
        assert_eq!(padded, PADDED_ECH_PROFILES);
        assert!(
            padded.iter().all(|name| name.starts_with("firefox")),
            "{padded:?}"
        );
        // Kage's own Firefox profiles are padded as their base is.
        for own in OWN_PROFILES {
            assert_eq!(
                padded.contains(&own.base.to_owned()),
                own.family == Family::Firefox,
                "{}",
                own.name()
            );
        }
    }

    #[test]
    fn the_lists_kage_builds_are_the_captures_code_points() {
        for own in OWN_PROFILES {
            let capture = crate::selftest::browser_capture(own.family.engine().as_str(), own.major)
                .and_then(|capture| capture.tls)
                .unwrap_or_else(|| panic!("{}: no capture with its lists", own.name()));
            for os in CLAIMED_OSES {
                let tls = ProfileChoice::named(&own.name(), os)
                    .unwrap()
                    .transport()
                    .tls_options
                    .unwrap();
                let codes = |list: Option<&str>| -> Vec<&str> {
                    list.unwrap_or_default()
                        .split(':')
                        .map(code_point)
                        .collect()
                };
                assert_eq!(
                    codes(tls.cipher_list.as_deref()),
                    capture.ciphers,
                    "{} {os}",
                    own.name()
                );
                assert_eq!(
                    codes(tls.curves_list.as_deref()),
                    capture.groups,
                    "{} {os}",
                    own.name()
                );
            }
        }
    }

    /// Kage's own profiles (ADR 0017): what each one changes of its base,
    /// and that the rest is the base's.
    #[test]
    fn kages_own_profiles_are_their_base_with_what_the_capture_showed() {
        assert_eq!(OWN_PROFILES.len(), 1);
        let shipped = profile_names();
        for own in OWN_PROFILES {
            // A name of its own, never one wreq-util ships: a pin that
            // brings one fails here and the two must be reconciled.
            assert!(!shipped.contains(&own.name()), "{}", own.name());
            assert_eq!(
                family_and_major(own.base).map(|(family, _)| family),
                Some(own.family)
            );
            assert!(own.major > newest_major(own.family).unwrap());
            assert_eq!(own_profile(own.family, own.major), Some(own));
            assert_eq!(own_profile_named(&own.name()), Some(own));
            // Each one is verified, and each verified major has one.
            assert!(VERIFIED_MAJORS.contains(&(own.family.engine(), own.major)));
        }
        for (engine, major) in VERIFIED_MAJORS {
            assert!(own_profile(Family::of_engine(*engine), *major).is_some());
        }
        assert_eq!(own_profile_named("firefox_151"), None);
        assert_eq!(own_profile(Family::Chrome, 155), None);

        let base = ProfileChoice::named("firefox_151", ClaimedOs::Windows).unwrap();
        let ours = ProfileChoice::named("firefox_156", ClaimedOs::Windows).unwrap();
        assert_eq!(ours.name(), "firefox_156");
        assert_eq!(ours.family(), Family::Firefox);
        assert_eq!(ours.major(), 156);
        assert_eq!(ours.own().map(|own| own.base), Some("firefox_151"));
        assert_eq!(base.own(), None);
        assert_eq!(ours.fixture_stem(), "firefox_156-windows");

        // TLS: Firefox 156's cipher list and groups; every other option is
        // the base's.
        let tls = |choice: &ProfileChoice| choice.transport().tls_options.unwrap();
        let (mut theirs, mine) = (tls(&base), tls(&ours));
        assert_eq!(mine.cipher_list.as_deref(), Some(FIREFOX_156_CIPHERS));
        assert_ne!(theirs.cipher_list, mine.cipher_list);
        let suites: Vec<&str> = FIREFOX_156_CIPHERS.split(':').collect();
        assert_eq!(suites.len(), 15);
        let their_suites: Vec<String> = theirs
            .cipher_list
            .as_deref()
            .unwrap()
            .split(':')
            .filter(|suite| {
                !suite.starts_with("TLS_ECDHE_ECDSA_WITH_AES_") || !suite.ends_with("_CBC_SHA")
            })
            .map(str::to_owned)
            .collect();
        assert_eq!(
            their_suites, suites,
            "the base's list without c009 and c00a, in its order"
        );
        theirs.cipher_list.clone_from(&mine.cipher_list);
        assert_eq!(mine.curves_list.as_deref(), Some(FIREFOX_156_GROUPS));
        assert_eq!(
            theirs.curves_list.as_deref(),
            Some("X25519MLKEM768:X25519:P-256:P-384:P-521:ffdhe2048:ffdhe3072"),
            "the base's groups, of which Firefox 156 leaves out the finite field ones"
        );
        theirs.curves_list.clone_from(&mine.curves_list);
        assert_eq!(format!("{theirs:?}"), format!("{mine:?}"));
        // HTTP/2: the base's options, but the weight of a request's
        // HEADERS frame, which Camoufox 156 sends as 41 (42 meant).
        let http2 = |choice: &ProfileChoice| choice.transport().http2_options.unwrap();
        let (mut theirs, mine) = (http2(&base), http2(&ours));
        assert_eq!(
            mine.headers_stream_dependency,
            Some(StreamDependency::new(StreamId::zero(), 41, false))
        );
        assert_eq!(
            theirs.headers_stream_dependency,
            Some(StreamDependency::new(StreamId::zero(), 21, false))
        );
        theirs.headers_stream_dependency = mine.headers_stream_dependency;
        assert_eq!(format!("{theirs:?}"), format!("{mine:?}"));

        // Identity: the base's values with the version moved.
        for os in CLAIMED_OSES {
            let base = ProfileChoice::named("firefox_151", os)
                .unwrap()
                .base_headers()
                .unwrap();
            let ours = ProfileChoice::named("firefox_156", os)
                .unwrap()
                .base_headers()
                .unwrap();
            let agent = ours.user_agent.to_str().unwrap();
            assert!(
                agent.ends_with("rv:156.0) Gecko/20100101 Firefox/156.0"),
                "{agent}"
            );
            assert_eq!(
                agent,
                base.user_agent.to_str().unwrap().replace("151.0", "156.0"),
                "{os}"
            );
            assert_eq!(ours.accept_document, base.accept_document);
            assert_eq!(ours.accept_encoding, base.accept_encoding);
            assert_eq!(ours.client_hints, None);
        }
        let agent = ProfileChoice::named("firefox_156", ClaimedOs::Windows)
            .unwrap()
            .base_headers()
            .unwrap()
            .user_agent;
        assert_eq!(
            agent,
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:156.0) Gecko/20100101 Firefox/156.0"
        );
    }

    #[test]
    fn a_user_agent_is_moved_to_another_major_the_way_each_browser_writes_it() {
        assert_eq!(
            present_major(
                Family::Chrome,
                149,
                156,
                "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) \
                 Chrome/149.0.0.0 Safari/537.36"
            ),
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) \
             Chrome/156.0.0.0 Safari/537.36"
        );
        assert_eq!(
            present_major(
                Family::Firefox,
                151,
                156,
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15; rv:151.0) Gecko/20100101 Firefox/151.0"
            ),
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15; rv:156.0) Gecko/20100101 Firefox/156.0"
        );
        // A string that does not name the major is left alone.
        assert_eq!(present_major(Family::Firefox, 151, 156, "curl/8"), "curl/8");
    }

    #[test]
    fn a_major_without_a_profile_resolves_to_nothing() {
        // The engines' real majors today: Camoufox 156 (Camoufox 152 before
        // it, D29) and Chrome stable 155/156. wreq-util 0.2.0 has neither;
        // Firefox 156 has Kage's own profile (ADR 0017), and nothing has
        // Chrome 155 or the majors below (spec §6.1 step 4, risk R7).
        // A verified major resolves, on every system, to Kage's own profile
        // of that major; a browser-only one resolves to nothing.
        for &(engine, major) in VERIFIED_MAJORS {
            for os in CLAIMED_OSES {
                let resolved = resolve(engine, major, os).unwrap();
                assert_eq!(resolved.browser_major, major);
                assert!(resolved.choice.own().is_some(), "{engine} {major} {os}");
            }
        }
        // Kage's own majors of a family are its own profiles' majors.
        for family in [Family::Firefox, Family::Chrome] {
            let own: Vec<u32> = OWN_PROFILES
                .iter()
                .filter(|own| own.family == family)
                .map(|own| own.major)
                .collect();
            assert_eq!(own_majors(family), own, "{family:?}");
        }
        for &(engine, major) in BROWSER_ONLY_MAJORS {
            for os in CLAIMED_OSES {
                assert_eq!(resolve(engine, major, os), None, "{engine} {major} {os}");
            }
        }
        for (engine, major) in [
            (Engine::Firefox, 152),
            (Engine::Firefox, 155),
            (Engine::Firefox, 157),
            (Engine::Chromium, 157),
            (Engine::Chromium, 150),
            (Engine::Chromium, 155),
            (Engine::Chromium, 156),
            (Engine::Chromium, 0),
            (Engine::Firefox, u32::MAX),
            // Shipped by wreq-util, but of an older generation.
            (Engine::Chromium, 120),
            (Engine::Chromium, 141),
            (Engine::Firefox, 143),
            (Engine::Firefox, 128),
        ] {
            for os in CLAIMED_OSES {
                assert_eq!(resolve(engine, major, os), None, "{engine} {major} {os}");
            }
        }
        // A Firefox major never resolves to a Chrome profile: Kage's own
        // `firefox_156` is no Chrome 156.
        for os in CLAIMED_OSES {
            let firefox = resolve(Engine::Firefox, 156, os).unwrap();
            assert!(firefox.is_exact());
            assert_eq!(firefox.choice.name(), "firefox_156");
            assert_eq!(firefox.choice.os(), os);
            assert_eq!(firefox.user_agent, None);
            assert_eq!(firefox.client_hint_brands, None);
        }
        // The neighbours that are mapped resolve.
        assert!(resolve(Engine::Firefox, 151, ClaimedOs::Linux).is_some());
        assert!(resolve(Engine::Chromium, 149, ClaimedOs::Macos).is_some());
        assert!(resolve(Engine::Chromium, 142, ClaimedOs::Windows).is_some());
        // A Chrome major never resolves to a Firefox profile or back.
        assert_eq!(
            resolve(Engine::Chromium, 151, ClaimedOs::Windows),
            None,
            "there is a firefox_151 but no chrome_151"
        );
    }

    #[test]
    fn a_derived_profile_presents_the_engines_major_on_the_newest_transport() {
        let chrome = derive(Family::Chrome, 156, ClaimedOs::Windows).unwrap();
        assert!(!chrome.is_exact());
        assert_eq!(chrome.choice.name(), "chrome_149");
        assert_eq!(chrome.browser_major, 156);
        assert_eq!(
            chrome.user_agent.as_deref(),
            Some(
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) \
                 Chrome/156.0.0.0 Safari/537.36"
            )
        );
        assert_eq!(chrome.client_hint_brands, Some(chrome_brands(156)));

        let firefox = derive(Family::Firefox, 152, ClaimedOs::Macos).unwrap();
        assert_eq!(firefox.choice.name(), "firefox_151");
        assert_eq!(
            firefox.user_agent.as_deref(),
            Some(
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15; rv:152.0) Gecko/20100101 \
                 Firefox/152.0"
            )
        );
        assert_eq!(firefox.client_hint_brands, None);

        // Nothing is derived for a major the profiles already reach.
        assert_eq!(derive(Family::Chrome, 149, ClaimedOs::Windows), None);
        assert_eq!(derive(Family::Firefox, 100, ClaimedOs::Windows), None);
    }

    #[test]
    fn the_brand_list_is_chromiums_own_computation() {
        // The strings wreq-util records for real Chrome releases.
        for (major, expected) in [
            (
                145,
                r#""Not:A-Brand";v="99", "Google Chrome";v="145", "Chromium";v="145""#,
            ),
            (
                146,
                r#""Chromium";v="146", "Not-A.Brand";v="24", "Google Chrome";v="146""#,
            ),
            (
                147,
                r#""Google Chrome";v="147", "Not.A/Brand";v="8", "Chromium";v="147""#,
            ),
            (
                148,
                r#""Chromium";v="148", "Google Chrome";v="148", "Not/A)Brand";v="99""#,
            ),
            (
                149,
                r#""Google Chrome";v="149", "Chromium";v="149", "Not)A;Brand";v="24""#,
            ),
        ] {
            assert_eq!(chrome_brands(major), expected);
        }
        // Every list names the three brands once, with the major twice.
        for major in 150..170 {
            let list = chrome_brands(major);
            assert_eq!(list.matches("\"Chromium\"").count(), 1, "{list}");
            assert_eq!(list.matches("\"Google Chrome\"").count(), 1, "{list}");
            assert_eq!(list.matches("Brand\"").count(), 1, "{list}");
            assert_eq!(list.matches(&format!("v=\"{major}\"")).count(), 2, "{list}");
        }
    }

    #[test]
    fn a_configured_engine_major_must_resolve() {
        assert_eq!(check_engine_majors(None, None), Ok(()));
        assert_eq!(check_engine_majors(Some(149), Some(151)), Ok(()));
        assert_eq!(check_engine_majors(Some(142), None), Ok(()));

        // Chrome 155 was captured in M4, and no profile this build can make
        // equals it: it is accepted as the engine's major and resolves to
        // nothing, so its personas are browser-only. Firefox 156, captured
        // in the Camoufox 156 milestone, has Kage's own profile (ADR 0017).
        assert_eq!(BROWSER_ONLY_MAJORS, [(Engine::Chromium, 155)]);
        assert!(CHROME_155_NEEDS.contains("ML-DSA"), "{CHROME_155_NEEDS}");
        assert!(
            CHROME_155_NEEDS.contains("trust_anchors"),
            "{CHROME_155_NEEDS}"
        );
        assert_eq!(check_engine_majors(Some(155), None), Ok(()));
        assert_eq!(check_engine_majors(None, Some(156)), Ok(()));
        // What a deployment of this release sets.
        assert_eq!(check_engine_majors(Some(155), Some(156)), Ok(()));
        for os in CLAIMED_OSES {
            assert_eq!(resolve(Engine::Chromium, 155, os), None);
            assert!(resolve(Engine::Firefox, 156, os).is_some());
        }
        // A major is browser-only for its own engine and no other.
        assert!(check_engine_majors(Some(156), None).is_err());
        assert!(check_engine_majors(None, Some(155)).is_err());
        // The major of the previous image is no engine's any more: a
        // configuration that still names it fails, so that the key moves
        // with the image.
        let previous = check_engine_majors(None, Some(152)).unwrap_err();
        assert!(
            previous.starts_with("engines.firefox.browser_major:"),
            "{previous}"
        );
        // A major is never both verified and browser-only.
        for entry in BROWSER_ONLY_MAJORS {
            assert!(!VERIFIED_MAJORS.contains(entry));
        }

        // A major nobody captured yet still fails: the gate that makes a
        // milestone record its capture before it sets the key.
        let chrome = check_engine_majors(Some(156), None).unwrap_err();
        assert!(
            chrome.starts_with("engines.chromium.browser_major:"),
            "{chrome}"
        );
        assert!(chrome.contains("chrome 156"), "{chrome}");
        assert!(
            chrome.contains("142, 143, 144, 145, 146, 147, 148, 149"),
            "{chrome}"
        );
        assert!(chrome.contains("fingerprint-echo.md"), "{chrome}");

        let firefox = check_engine_majors(Some(149), Some(157)).unwrap_err();
        assert!(
            firefox.starts_with("engines.firefox.browser_major:"),
            "{firefox}"
        );
        assert!(firefox.contains("firefox 157"), "{firefox}");
    }

    #[test]
    fn unknown_and_unsupported_names_are_told_apart() {
        let error = ProfileChoice::named("chrome_9000", ClaimedOs::Windows).unwrap_err();
        let message = error.to_string();
        assert!(matches!(error, ProfileError::Unknown { .. }));
        assert!(message.contains("chrome_9000"), "{message}");
        assert!(message.contains("chrome_149"), "{message}");
        assert!(message.contains("firefox_151"), "{message}");
        assert!(message.contains("firefox_156"), "{message}");
        assert!(!message.contains("okhttp"), "{message}");
        assert!(!message.contains("edge_"), "{message}");

        for name in ["edge_148", "safari_26.4", "okhttp_5", "firefox_private_136"] {
            assert_eq!(
                ProfileChoice::named(name, ClaimedOs::Windows).unwrap_err(),
                ProfileError::Unsupported(name.to_owned()),
            );
        }
    }

    #[test]
    fn platforms_are_the_three_a_persona_can_claim() {
        assert_eq!(os_named("windows"), Ok(ClaimedOs::Windows));
        assert_eq!(os_named("macos"), Ok(ClaimedOs::Macos));
        assert_eq!(os_named("linux"), Ok(ClaimedOs::Linux));
        for name in ["android", "ios", "Windows", ""] {
            assert_eq!(
                os_named(name),
                Err(ProfileError::UnknownPlatform(name.to_owned()))
            );
        }
    }

    #[test]
    fn a_choice_names_itself() {
        let choice = ProfileChoice::named("firefox_151", ClaimedOs::Macos).unwrap();

        assert_eq!(choice.to_string(), "firefox_151 on macos");
        assert_eq!(choice.fixture_stem(), "firefox_151-macos");
        assert_eq!(
            format!("{choice:?}"),
            "ProfileChoice { name: \"firefox_151\", os: \"macos\", .. }"
        );
        assert_eq!(Family::Chrome.to_string(), "chrome");
        assert_eq!(Family::of_engine(Engine::Firefox), Family::Firefox);
        assert_eq!(
            Family::of_engine(Engine::Chromium).engine(),
            Engine::Chromium
        );
    }
}
