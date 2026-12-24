//! A persona on the http path (spec §6.1 step 4, §6.4, §9): which wreq
//! profile it presents, and the client that presents it.
//!
//! The browser is who a persona is; the http path may only speak for it
//! when it can be the same browser on the wire. Two rules decide that:
//!
//! - **At generation** the persona's engine, browser major and claimed
//!   system are mapped to an emulation profile of that same major
//!   ([`kage_http::profile::resolve`]): wreq-util's own, or the one Kage
//!   builds for a major that a capture of the real browser verified (ADR
//!   0017). Without one the persona is browser-only and `wreq_profile` is
//!   null; a persona stored so gains its major's profile when a build
//!   that has one first starts.
//! - **Whenever the http path is used**, and whenever cookies move between
//!   the two paths, the stored profile must still be the one the persona's
//!   engine major resolves to, and the persona's `User-Agent` must name
//!   that major. A persona whose browser moved to another major than its
//!   profile presents keeps its cookies in the browser.
//! - **At level 1** that major must be the one the engine runs
//!   (`engines.<engine>.browser_major`): a persona of an older one is moved
//!   first, as before its browser opens (ADR 0024, [`at_level_one`]).
//!
//! The client is built with the persona's own `User-Agent` and, for
//! Chrome, the `sec-ch-ua` brand list of its real major, through the
//! identity override that callers of the API cannot reach, and with the
//! persona's languages; its cookie jar is the persona's own.

use std::collections::HashMap;
use std::fmt;
use std::sync::{PoisonError, RwLock};

use kage_core::config::EnginesConfig;
use kage_core::domain::{ClaimedOs, Engine, Persona, ProxyEndpoint};
use kage_core::ids::ProxyId;
use kage_http::profile::{self, Family};
use kage_http::{ClientFactory, ClientSpec, HttpClient, HttpSettings, IdentityOverride};
use kage_proxy::health::{EmulatedClientFactory, ProbeClientError, ProbeClientFactory};

/// Why a persona has no http path.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HttpPathOff {
    /// No emulation profile looks like the persona's browser on the wire:
    /// it is browser-only (spec risk R7).
    #[error("it has no emulation profile and is browser-only")]
    NoProfile,
    /// The stored profile is not one this build can present.
    #[error("its emulation profile {0:?} is not one this build knows")]
    UnknownProfile(String),
    /// The stored profile presents another browser than the persona's
    /// engine is, or another major than the engine now bundles.
    #[error(
        "its emulation profile {profile} does not present {engine} {browser_major}, the browser \
         it runs"
    )]
    MajorMismatch {
        /// The stored profile.
        profile: String,
        /// The persona's engine.
        engine: Engine,
        /// The major of the persona's browser.
        browser_major: u32,
    },
    /// The persona's `User-Agent` does not name the major its profile
    /// presents: the http path would send one browser's handshake under
    /// another's name.
    #[error(
        "its User-Agent does not name {browser_major}, the major its emulation profile \
         {profile} presents"
    )]
    UserAgentMajor {
        /// The stored profile.
        profile: String,
        /// The major the profile presents.
        browser_major: u32,
    },
    /// The configuration does not say which major the engine runs, so
    /// nobody knows what the persona's browser would send.
    #[error("engines.{0}.browser_major is not set")]
    NotConfigured(Engine),
    /// The persona was moved to a newer major than the configuration
    /// names, and a browser never goes back.
    #[error("its browser is {engine} {browser_major}, newer than the {configured} configured")]
    Newer {
        /// The persona's engine.
        engine: Engine,
        /// The persona's browser major.
        browser_major: u32,
        /// The major `engines.<engine>.browser_major` names.
        configured: u32,
    },
}

/// What a persona is at level 1 while its engine runs the configured major.
#[derive(Debug, Clone, PartialEq)]
pub enum LevelOne {
    /// It is of that major: its http client.
    Ready(Box<ClientSpec>),
    /// It is of an older one, and is moved to this major before its first
    /// request.
    AfterMove(u32),
    /// It has no level 1.
    Off {
        /// Why.
        reason: HttpPathOff,
        /// Whether that stays so with this build and this configuration.
        for_good: bool,
    },
}

impl LevelOne {
    /// Whether the persona can be given work at level 1.
    pub const fn is_on(&self) -> bool {
        !matches!(self, Self::Off { .. })
    }
}

/// Whether a persona has level 1 (ADR 0024). It never sends a major there
/// that its browser would not send next: only one of the major `engines`
/// names is sent, and one of an older major is moved first
/// ([`crate::PersonaManager::for_level_one`]).
pub fn at_level_one(persona: &Persona, engines: &EnginesConfig) -> LevelOne {
    let engine = persona.engine;
    let never = |reason| LevelOne::Off {
        reason,
        for_good: true,
    };
    let Some(configured) = engines.browser_major(engine) else {
        return never(HttpPathOff::NotConfigured(engine));
    };
    if persona.browser_major > configured {
        return never(HttpPathOff::Newer {
            engine,
            browser_major: persona.browser_major,
            configured,
        });
    }
    if profile_for(engine, configured, persona.claimed_os).is_none() {
        return never(HttpPathOff::NoProfile);
    }
    if persona.browser_major < configured {
        return LevelOne::AfterMove(configured);
    }
    match http_spec(persona) {
        Ok(spec) => LevelOne::Ready(Box::new(spec)),
        Err(reason) => LevelOne::Off {
            reason,
            for_good: false,
        },
    }
}

/// Whether a `User-Agent` names a browser major the way the family writes
/// it: `rv:156.0)` and `Firefox/156.0` for Firefox, `Chrome/155.` for
/// Chrome.
fn names_major(family: Family, user_agent: &str, major: u32) -> bool {
    match family {
        Family::Firefox => {
            user_agent.contains(&format!("rv:{major}.0)"))
                && user_agent.contains(&format!("Firefox/{major}.0"))
        }
        Family::Chrome => user_agent.contains(&format!("Chrome/{major}.")),
    }
}

/// The wreq profile of a new persona: the name to store, or `None` for a
/// browser-only persona.
pub fn profile_for(engine: Engine, browser_major: u32, os: ClaimedOs) -> Option<String> {
    profile::resolve(engine, browser_major, os).map(|resolved| resolved.choice.name().to_owned())
}

/// The client of a persona on the http path: its profile, its languages,
/// its exact `User-Agent` and brand list, and its own cookie jar.
///
/// # Errors
///
/// [`HttpPathOff`] when the persona has no profile, when the profile it has
/// is not what its browser major resolves to (the profile-major rule of
/// spec §6.4), or when its `User-Agent` names another major than that
/// profile presents.
pub fn http_spec(persona: &Persona) -> Result<ClientSpec, HttpPathOff> {
    let name = persona
        .wreq_profile
        .as_deref()
        .ok_or(HttpPathOff::NoProfile)?;
    let mismatch = || HttpPathOff::MajorMismatch {
        profile: name.to_owned(),
        engine: persona.engine,
        browser_major: persona.browser_major,
    };
    let (family, _) = profile::family_and_major(name)
        .ok_or_else(|| HttpPathOff::UnknownProfile(name.to_owned()))?;
    if family != Family::of_engine(persona.engine) {
        return Err(mismatch());
    }
    let resolved = profile::resolve(persona.engine, persona.browser_major, persona.claimed_os)
        .filter(|resolved| resolved.choice.name() == name)
        .ok_or_else(mismatch)?;
    if !names_major(family, &persona.user_agent, resolved.browser_major) {
        return Err(HttpPathOff::UserAgentMajor {
            profile: name.to_owned(),
            browser_major: resolved.browser_major,
        });
    }
    let client_hint_brands = match family {
        Family::Chrome => Some(profile::chrome_brands(persona.browser_major)),
        Family::Firefox => None,
    };
    Ok(ClientSpec::new(resolved.choice)
        .with_languages(persona.languages.iter().cloned())
        .with_identity(IdentityOverride {
            user_agent: Some(persona.user_agent.clone()),
            client_hint_brands,
        })
        .for_persona(persona.id))
}

/// Which persona lives behind which proxy, for the one caller that cannot
/// ask the store: the health probe, which builds its client synchronously
/// (`kage_proxy::health::ProbeClientFactory`).
///
/// The persona manager writes it whenever a persona is generated, changed
/// or retired. It holds only personas that have an http path.
#[derive(Default)]
pub struct Directory {
    specs: RwLock<HashMap<ProxyId, ClientSpec>>,
}

impl fmt::Debug for Directory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Directory")
            .field("personas", &self.len())
            .finish()
    }
}

impl Directory {
    /// An empty directory.
    pub fn new() -> Self {
        Self::default()
    }

    /// The directory of these stored personas, for a command that runs
    /// without the persona manager. It writes nothing: a persona stored
    /// without a profile counts with the one this build has for its
    /// browser's major, which the server stores at its next start.
    pub fn of_stored(personas: impl IntoIterator<Item = Persona>) -> Self {
        let directory = Self::new();
        for mut persona in personas {
            if persona.wreq_profile.is_none() {
                persona.wreq_profile =
                    profile_for(persona.engine, persona.browser_major, persona.claimed_os);
            }
            directory.record(&persona);
        }
        directory
    }

    /// Records the persona behind its proxy, or forgets the proxy when the
    /// persona is retired or has no http path.
    pub fn record(&self, persona: &Persona) {
        let spec = persona.is_live().then(|| http_spec(persona).ok()).flatten();
        let mut specs = self.specs.write().unwrap_or_else(PoisonError::into_inner);
        match spec {
            Some(spec) => {
                specs.insert(persona.proxy_id, spec);
            }
            None => {
                specs.remove(&persona.proxy_id);
            }
        }
    }

    /// Forgets the persona behind a proxy.
    pub fn forget(&self, proxy: ProxyId) {
        self.specs
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&proxy);
    }

    /// The http-path identity of the persona behind a proxy, if it has one.
    pub fn spec(&self, proxy: ProxyId) -> Option<ClientSpec> {
        self.specs
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&proxy)
            .cloned()
    }

    /// How many personas with an http path are recorded.
    pub fn len(&self) -> usize {
        self.specs
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// Whether no persona is recorded.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// The probe client once personas exist (spec §7.4): a probe through a
/// proxy carries the TLS, HTTP/2 and header fingerprint of the persona that
/// lives behind it, so the provider's echo sees the same browser as that
/// persona's real traffic. A proxy without a persona, or with a
/// browser-only one, is probed with the configured profile
/// (`proxies.health.profile`) as before.
///
/// Every probe is a fresh client without cookies: a probe opens a new
/// connection each time and leaves no trace in the persona's jar.
#[derive(Debug)]
pub struct PersonaProbeClients {
    directory: std::sync::Arc<Directory>,
    factory: ClientFactory,
    fallback: EmulatedClientFactory,
}

impl PersonaProbeClients {
    /// Probe clients for the personas of `directory`, with `settings` as
    /// the limits of a probe and `fallback` for proxies without one.
    pub fn new(
        directory: std::sync::Arc<Directory>,
        settings: HttpSettings,
        fallback: EmulatedClientFactory,
    ) -> Self {
        Self {
            directory,
            factory: ClientFactory::in_memory(settings),
            fallback,
        }
    }
}

impl PersonaProbeClients {
    /// The probe clients the configuration describes: the persona behind
    /// each proxy, with the limits and the fallback profile of
    /// `proxies.health`, every client trusting the operator's own
    /// authorities of `http.ca_file` as the persona's own clients do (spec
    /// §9, QA round three's level0-06).
    ///
    /// # Errors
    ///
    /// Fails when the configured profile is not one this build ships, or
    /// when `http.ca_file` cannot be read.
    pub fn from_config(
        directory: std::sync::Arc<Directory>,
        config: &kage_core::config::Config,
    ) -> Result<Self, ProbeClientError> {
        let anchor = kage_http::trust_anchor(&config.http).map_err(ProbeClientError::Build)?;
        let mut fallback = EmulatedClientFactory::from_config(&config.proxies.health)?;
        let mut factory = ClientFactory::in_memory(*fallback.settings());
        if let Some(pem) = anchor {
            fallback = fallback.with_trust_anchor(pem.clone());
            factory = factory.with_trust_anchor(pem);
        }
        Ok(Self {
            directory,
            factory,
            fallback,
        })
    }

    /// How many operator authorities the probe clients trust besides the
    /// public roots: the persona's and the fallback's alike.
    pub fn trust_anchors(&self) -> (usize, usize) {
        (self.factory.trust_anchors(), self.fallback.trust_anchors())
    }
}

impl ProbeClientFactory for PersonaProbeClients {
    fn client(&self, target: &ProxyEndpoint) -> Result<HttpClient, ProbeClientError> {
        match self.directory.spec(target.id) {
            // No error of the http path quotes the proxy's credentials.
            Some(spec) => self
                .factory
                .ephemeral(&spec, target)
                .map_err(|error| ProbeClientError::Build(error.to_string())),
            None => self.fallback.client(target),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use kage_core::domain::{ClaimedOs, Engine, PersonaState};
    use kage_http::profile::ProfileChoice;
    use kage_http::{Family, HttpSettings};
    use kage_proxy::health::{EmulatedClientFactory, ProbeClientFactory};

    use kage_core::config::EnginesConfig;

    use super::{
        Directory, HttpPathOff, LevelOne, PersonaProbeClients, at_level_one, http_spec, profile_for,
    };
    use crate::test_support::{endpoint, persona};

    #[test]
    fn a_new_persona_gets_the_profile_of_its_own_major_or_none() {
        assert_eq!(
            profile_for(Engine::Chromium, 149, ClaimedOs::Linux).as_deref(),
            Some("chrome_149")
        );
        assert_eq!(
            profile_for(Engine::Firefox, 151, ClaimedOs::Windows).as_deref(),
            Some("firefox_151")
        );
        // The engines of this release: Kage's own profile fits Camoufox
        // 156 on every system; a capture proved that no profile this build
        // can make fits Chrome 155, so its personas are browser-only (ADR
        // 0017).
        assert_eq!(profile_for(Engine::Chromium, 155, ClaimedOs::Linux), None);
        for os in [ClaimedOs::Windows, ClaimedOs::Macos, ClaimedOs::Linux] {
            assert_eq!(
                profile_for(Engine::Firefox, 156, os).as_deref(),
                Some("firefox_156")
            );
        }
        // Nor did the one before.
        assert_eq!(profile_for(Engine::Firefox, 152, ClaimedOs::Windows), None);
    }

    #[test]
    fn the_http_client_is_the_persona_with_its_own_identity_and_jar() {
        let chrome = persona(Engine::Chromium, 149);
        let spec = http_spec(&chrome).unwrap();

        assert_eq!(spec.profile.name(), "chrome_149");
        assert_eq!(spec.profile.os(), ClaimedOs::Linux);
        assert_eq!(spec.profile.family(), Family::Chrome);
        assert_eq!(spec.languages, chrome.languages);
        assert_eq!(
            spec.identity.user_agent.as_deref(),
            Some(chrome.user_agent.as_str())
        );
        // The brand list is the one Chrome 149 computes for itself.
        let brands = spec.identity.client_hint_brands.unwrap();
        assert!(brands.contains("\"Google Chrome\";v=\"149\""), "{brands}");
        assert_eq!(spec.persona, Some(chrome.id));

        let firefox = persona(Engine::Firefox, 151);
        let spec = http_spec(&firefox).unwrap();
        assert_eq!(spec.profile.name(), "firefox_151");
        assert_eq!(spec.profile.os(), ClaimedOs::Windows);
        assert_eq!(spec.identity.client_hint_brands, None);
        assert_eq!(spec.languages, ["de", "en-US", "en"]);

        // Kage's own profile is a persona's like any other.
        let camoufox = persona(Engine::Firefox, 156);
        let spec = http_spec(&camoufox).unwrap();
        assert_eq!(spec.profile.name(), "firefox_156");
        assert!(spec.profile.own().is_some());
        assert_eq!(spec.languages, ["de", "en-US", "en"]);
    }

    #[test]
    fn the_http_path_is_off_when_the_profile_is_not_the_browsers_major() {
        // Browser-only: no profile.
        let mut browser_only = persona(Engine::Chromium, 155);
        browser_only.wreq_profile = None;
        assert_eq!(http_spec(&browser_only), Err(HttpPathOff::NoProfile));

        // The engine image moved to a major the profile does not present.
        let mut upgraded = persona(Engine::Chromium, 149);
        upgraded.browser_major = 155;
        let error = http_spec(&upgraded).unwrap_err();
        assert_eq!(
            error,
            HttpPathOff::MajorMismatch {
                profile: "chrome_149".to_owned(),
                engine: Engine::Chromium,
                browser_major: 155,
            }
        );
        assert!(error.to_string().contains("chromium 155"), "{error}");

        // An older profile under a newer mapped major is no match either.
        let mut stale = persona(Engine::Chromium, 149);
        stale.wreq_profile = Some("chrome_148".to_owned());
        assert!(matches!(
            http_spec(&stale),
            Err(HttpPathOff::MajorMismatch { .. })
        ));

        // A profile of the other browser, and one nobody ships.
        let mut crossed = persona(Engine::Chromium, 149);
        crossed.wreq_profile = Some("firefox_151".to_owned());
        assert!(matches!(
            http_spec(&crossed),
            Err(HttpPathOff::MajorMismatch { .. })
        ));
        let mut unknown = persona(Engine::Chromium, 149);
        unknown.wreq_profile = Some("edge_148".to_owned());
        assert_eq!(
            http_spec(&unknown),
            Err(HttpPathOff::UnknownProfile("edge_148".to_owned()))
        );

        // A User-Agent that names another major than the profile presents:
        // the handshake of one browser under the name of another.
        let mut renamed = persona(Engine::Firefox, 156);
        renamed.user_agent = renamed.user_agent.replace("rv:156.0", "rv:155.0");
        let error = http_spec(&renamed).unwrap_err();
        assert_eq!(
            error,
            HttpPathOff::UserAgentMajor {
                profile: "firefox_156".to_owned(),
                browser_major: 156,
            }
        );
        assert!(error.to_string().contains("156"), "{error}");
        let mut renamed = persona(Engine::Firefox, 156);
        renamed.user_agent = renamed.user_agent.replace("Firefox/156.0", "Firefox/157.0");
        assert!(matches!(
            http_spec(&renamed),
            Err(HttpPathOff::UserAgentMajor { .. })
        ));
        let mut renamed = persona(Engine::Chromium, 149);
        renamed.user_agent = renamed.user_agent.replace("Chrome/149.", "Chrome/148.");
        assert!(matches!(
            http_spec(&renamed),
            Err(HttpPathOff::UserAgentMajor { .. })
        ));
    }

    #[test]
    fn level_one_is_only_for_the_major_the_engine_runs() {
        let engines = |chromium, firefox| {
            let mut engines = EnginesConfig::default();
            engines.chromium.browser_major = chromium;
            engines.firefox.browser_major = firefox;
            engines
        };
        let now = engines(Some(155), Some(156));
        let current = persona(Engine::Firefox, 156);
        let ready = at_level_one(&current, &now);
        assert_eq!(
            ready,
            LevelOne::Ready(Box::new(http_spec(&current).unwrap()))
        );
        assert!(ready.is_on());

        // One of an older major is moved first, whether that major has a
        // profile (151) or none (152).
        for older in [151, 152] {
            let level = at_level_one(&persona(Engine::Firefox, older), &now);
            assert_eq!(level, LevelOne::AfterMove(156), "{older}");
            assert!(level.is_on());
        }

        // Never again: no profile for the engine's major, a persona of a
        // newer one, and a major nobody named.
        let never = [
            (Engine::Chromium, 155, now, HttpPathOff::NoProfile),
            (Engine::Chromium, 149, now, HttpPathOff::NoProfile),
            (
                Engine::Firefox,
                156,
                engines(None, Some(151)),
                HttpPathOff::Newer {
                    engine: Engine::Firefox,
                    browser_major: 156,
                    configured: 151,
                },
            ),
            (
                Engine::Firefox,
                156,
                engines(Some(155), None),
                HttpPathOff::NotConfigured(Engine::Firefox),
            ),
        ];
        for (engine, major, engines, reason) in never {
            let level = at_level_one(&persona(engine, major), &engines);
            assert!(!level.is_on());
            assert_eq!(
                level,
                LevelOne::Off {
                    reason,
                    for_good: true
                },
                "{engine} {major}"
            );
        }

        // One that lacks its major's profile gains it at the next start.
        let mut waits = current;
        waits.wreq_profile = None;
        assert_eq!(
            at_level_one(&waits, &now),
            LevelOne::Off {
                reason: HttpPathOff::NoProfile,
                for_good: false
            }
        );
    }

    #[test]
    fn the_directory_holds_live_personas_that_have_an_http_path() {
        let directory = Directory::new();
        assert!(directory.is_empty());
        let chrome = persona(Engine::Chromium, 149);
        let mut browser_only = persona(Engine::Chromium, 155);
        browser_only.wreq_profile = None;

        directory.record(&chrome);
        directory.record(&browser_only);
        assert_eq!(directory.len(), 1);
        assert_eq!(
            directory.spec(chrome.proxy_id).unwrap().persona,
            Some(chrome.id)
        );
        assert_eq!(directory.spec(browser_only.proxy_id), None);
        assert!(format!("{directory:?}").contains("personas: 1"));

        // Retired, or forgotten with its proxy: gone.
        let mut retired = chrome.clone();
        retired.state = PersonaState::Retired;
        directory.record(&retired);
        assert!(directory.is_empty());
        directory.record(&chrome);
        directory.forget(chrome.proxy_id);
        assert!(directory.is_empty());
    }

    /// F488: what `kage proxy health` knows of the personas is what the
    /// server's directory holds once it has started.
    #[test]
    fn a_directory_of_stored_personas_is_the_servers() {
        let firefox = persona(Engine::Firefox, 156);
        // Generated before this build had a profile for its major.
        let mut before = persona(Engine::Firefox, 156);
        before.wreq_profile = None;
        let browser_only = persona(Engine::Chromium, 155);
        let mut retired = persona(Engine::Firefox, 156);
        retired.state = PersonaState::Retired;
        let proxies = [&firefox, &before, &browser_only, &retired].map(|persona| persona.proxy_id);

        let directory = Directory::of_stored([firefox, before, browser_only, retired]);

        assert_eq!(
            proxies.map(|proxy| directory
                .spec(proxy)
                .map(|spec| spec.profile.name().to_owned())),
            [
                Some("firefox_156".to_owned()),
                Some("firefox_156".to_owned()),
                None,
                None
            ]
        );
    }

    #[test]
    fn a_probe_presents_as_the_persona_behind_the_proxy() {
        let directory = Arc::new(Directory::new());
        let firefox = persona(Engine::Firefox, 151);
        directory.record(&firefox);
        let fallback = EmulatedClientFactory::new(
            ProfileChoice::named("chrome_149", ClaimedOs::Windows).unwrap(),
            Duration::from_secs(20),
        )
        .unwrap();
        let clients =
            PersonaProbeClients::new(Arc::clone(&directory), HttpSettings::default(), fallback);

        // Behind the persona's proxy: its own browser, without its jar.
        let own = clients.client(&endpoint(firefox.proxy_id)).unwrap();
        assert_eq!(own.profile().name(), "firefox_151");
        assert_eq!(
            own.identity().user_agent().to_str().unwrap(),
            firefox.user_agent
        );
        assert!(own.jar().is_empty());
        // Behind a proxy without a persona: the configured profile.
        let other = clients
            .client(&endpoint(kage_core::ids::ProxyId::new()))
            .unwrap();
        assert_eq!(other.profile().name(), "chrome_149");
    }

    /// QA round three's level0-06: the probe clients trust the operator's
    /// own authorities of `http.ca_file` as the persona's clients do, the
    /// persona's and the fallback alike; a file that cannot be read stops
    /// the start with the key's name.
    #[test]
    fn the_probe_clients_trust_the_operators_authorities() {
        let mut config = kage_core::config::Config::load(
            None,
            [
                ("KAGE__DATABASE__URL", "postgres://kage@localhost/kage"),
                ("KAGE__SIDECAR__TOKEN", "token"),
                (
                    "KAGE__SECRETS__MASTER_KEY",
                    "0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f",
                ),
            ]
            .map(|(key, value)| (key.to_owned(), value.to_owned())),
        )
        .unwrap();
        let directory = Arc::new(Directory::new());
        let plain = PersonaProbeClients::from_config(Arc::clone(&directory), &config).unwrap();
        assert_eq!(plain.trust_anchors(), (0, 0));

        let dir = tempfile::tempdir().unwrap();
        let ca = dir.path().join("ca.pem");
        std::fs::write(
            &ca,
            rcgen::CertificateParams::new(Vec::<String>::new())
                .unwrap()
                .self_signed(&rcgen::KeyPair::generate().unwrap())
                .unwrap()
                .pem(),
        )
        .unwrap();
        config.http.ca_file = Some(ca);
        let trusting = PersonaProbeClients::from_config(Arc::clone(&directory), &config).unwrap();
        assert_eq!(trusting.trust_anchors(), (1, 1));
        let fallback = EmulatedClientFactory::for_config(&config).unwrap();
        assert_eq!(fallback.trust_anchors(), 1);

        config.http.ca_file = Some(dir.path().join("missing.pem"));
        let error = PersonaProbeClients::from_config(directory, &config).unwrap_err();
        assert!(
            error.to_string().contains("http.ca_file: cannot read"),
            "{error}"
        );
    }
}
