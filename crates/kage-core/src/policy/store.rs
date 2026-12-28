//! Loading the policy files and keeping them current (spec §17).
//!
//! The three required files and the optional `consent-dialogs.yaml` (F89)
//! are validated together: a domain entry that names a pacing
//! profile missing from `pacing-profiles.yaml` makes the whole set invalid.
//! A set that fails to load never replaces the one in use: the store keeps
//! the last good policy and raises an alert.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::thread::JoinHandle;
use std::time::Duration;

use notify::{RecommendedWatcher, RecursiveMode, Watcher};

use super::consent::{CONSENT_FILE, ConsentDialogs, ConsentError};
use super::{DomainPolicies, PolicyError};
use crate::alert::{Alert, AlertKind, AlertSeverity, AlertSink};
use crate::classifier::{SignatureError, SignatureSet};
use crate::pacing::{PacingError, PacingProfiles};

/// File name of the per-domain policies.
pub const DOMAINS_FILE: &str = "domains.yaml";
/// File name of the block signatures.
pub const SIGNATURES_FILE: &str = "block-signatures.yaml";
/// File name of the pacing profiles.
pub const PACING_FILE: &str = "pacing-profiles.yaml";

/// How long the watcher waits for further changes before reloading, so that
/// an editor's several writes to one file cause one reload.
const DEBOUNCE: Duration = Duration::from_millis(250);

/// Why a policy directory could not be loaded.
#[derive(Debug, thiserror::Error)]
pub enum PolicyLoadError {
    /// A policy file could not be read.
    #[error("cannot read {}: {source}", path.display())]
    Read {
        /// The file.
        path: PathBuf,
        /// The I/O error.
        source: std::io::Error,
    },
    /// `domains.yaml` is invalid.
    #[error("{}: {source}", path.display())]
    Domains {
        /// The file.
        path: PathBuf,
        /// What is wrong with it.
        source: PolicyError,
    },
    /// `block-signatures.yaml` is invalid.
    #[error("{}: {source}", path.display())]
    Signatures {
        /// The file.
        path: PathBuf,
        /// What is wrong with it.
        source: SignatureError,
    },
    /// `pacing-profiles.yaml` is invalid.
    #[error("{}: {source}", path.display())]
    Pacing {
        /// The file.
        path: PathBuf,
        /// What is wrong with it.
        source: PacingError,
    },
    /// `consent-dialogs.yaml` is invalid.
    #[error("{}: {source}", path.display())]
    Consent {
        /// The file.
        path: PathBuf,
        /// What is wrong with it.
        source: ConsentError,
    },
}

impl PolicyLoadError {
    /// The file the error is about.
    pub fn path(&self) -> &Path {
        match self {
            Self::Read { path, .. }
            | Self::Domains { path, .. }
            | Self::Signatures { path, .. }
            | Self::Pacing { path, .. }
            | Self::Consent { path, .. } => path,
        }
    }
}

/// The policy files, validated together.
#[derive(Debug, Clone)]
pub struct PolicySet {
    /// `domains.yaml`.
    pub domains: DomainPolicies,
    /// `pacing-profiles.yaml`.
    pub pacing: PacingProfiles,
    /// `block-signatures.yaml`.
    pub signatures: SignatureSet,
    /// `consent-dialogs.yaml` (F89); none where the directory has no such
    /// file.
    pub consent: ConsentDialogs,
}

impl PolicySet {
    /// Validates three YAML documents as one set. `dir` is only used to
    /// name the files in errors.
    ///
    /// # Errors
    ///
    /// Fails on the first file that does not parse or validate, or when
    /// `domains` names a pacing profile that `pacing` does not define.
    pub fn from_yaml(
        dir: &Path,
        domains: &str,
        pacing: &str,
        signatures: &str,
    ) -> Result<Self, PolicyLoadError> {
        let pacing =
            PacingProfiles::from_yaml(pacing).map_err(|source| PolicyLoadError::Pacing {
                path: dir.join(PACING_FILE),
                source,
            })?;
        let domains_error = |source| PolicyLoadError::Domains {
            path: dir.join(DOMAINS_FILE),
            source,
        };
        let domains = DomainPolicies::from_yaml(domains).map_err(domains_error)?;
        domains.check_pacing(&pacing).map_err(domains_error)?;
        let signatures =
            SignatureSet::from_yaml(signatures).map_err(|source| PolicyLoadError::Signatures {
                path: dir.join(SIGNATURES_FILE),
                source,
            })?;
        Ok(Self {
            domains,
            pacing,
            signatures,
            consent: ConsentDialogs::default(),
        })
    }

    /// The same set with the consent dialogs of `text`, the content of
    /// `consent-dialogs.yaml`. `dir` is only used to name the file in the
    /// error.
    ///
    /// # Errors
    ///
    /// Fails when the file does not parse or validate.
    pub fn with_consent_yaml(mut self, dir: &Path, text: &str) -> Result<Self, PolicyLoadError> {
        self.consent =
            ConsentDialogs::from_yaml(text).map_err(|source| PolicyLoadError::Consent {
                path: dir.join(CONSENT_FILE),
                source,
            })?;
        Ok(self)
    }

    /// Checks the set against the configuration's `cache.max_ttl`
    /// ([`DomainPolicies::check_cache_bound`]). `dir` is only used to name
    /// the file in the error.
    ///
    /// # Errors
    ///
    /// Fails when `domains.yaml` names a longer cache lifetime.
    pub fn check_cache_bound(&self, dir: &Path, bound: Duration) -> Result<(), PolicyLoadError> {
        self.domains
            .check_cache_bound(bound)
            .map_err(|source| PolicyLoadError::Domains {
                path: dir.join(DOMAINS_FILE),
                source,
            })
    }

    /// Reads and validates the files in `dir`: the three required ones,
    /// and `consent-dialogs.yaml` where it is there. A directory without it
    /// recognises no consent dialog.
    ///
    /// # Errors
    ///
    /// Fails when a file cannot be read or the set does not validate.
    pub fn load(dir: &Path) -> Result<Self, PolicyLoadError> {
        Self::load_over(dir, None)
    }

    /// Reads and validates the files in `dir`, to replace the set
    /// `in_force` when there is one: an empty `domains.yaml` is refused
    /// then, so that it changes nothing (F127), and so is an empty
    /// `consent-dialogs.yaml` (F311). Where the built-in defaults, or no
    /// recognisers, are in force an empty file says the same, and the other
    /// files are read. A `consent-dialogs.yaml` that is gone is no empty
    /// one: it clears the recognisers.
    fn load_over(dir: &Path, in_force: Option<&Self>) -> Result<Self, PolicyLoadError> {
        let read = |name: &str| {
            let path = dir.join(name);
            std::fs::read_to_string(&path).map_err(|source| PolicyLoadError::Read { path, source })
        };
        let domains = read(DOMAINS_FILE)?;
        if in_force.is_some_and(|set| set.domains != DomainPolicies::default())
            && DomainPolicies::is_empty_document(&domains)
        {
            return Err(PolicyLoadError::Domains {
                path: dir.join(DOMAINS_FILE),
                source: PolicyError::EmptyOnReload,
            });
        }
        let pacing = read(PACING_FILE)?;
        let signatures = read(SIGNATURES_FILE)?;
        let set = Self::from_yaml(dir, &domains, &pacing, &signatures)?;
        match read(CONSENT_FILE) {
            Ok(consent)
                if in_force.is_some_and(|set| !set.consent.is_empty())
                    && ConsentDialogs::is_empty_document(&consent) =>
            {
                Err(PolicyLoadError::Consent {
                    path: dir.join(CONSENT_FILE),
                    source: ConsentError::EmptyOnReload,
                })
            }
            Ok(consent) => set.with_consent_yaml(dir, &consent),
            Err(PolicyLoadError::Read { source, .. })
                if source.kind() == std::io::ErrorKind::NotFound =>
            {
                Ok(set)
            }
            Err(error) => Err(error),
        }
    }
}

/// The policy in force, replaceable while the process runs.
///
/// [`PolicyStore::current`] is a cheap snapshot, which a reload leaves as it
/// is. A request is planned with one: its level, engines and pacing stay what
/// they were when it was taken up. The signatures an answer is judged by, and
/// the cooldown of a block, are asked for when the answer has come, so a rule
/// the operator corrected counts for a page that was under way.
pub struct PolicyStore {
    dir: PathBuf,
    current: RwLock<Arc<PolicySet>>,
    /// Held for the whole of a reload: of two at the same moment (the
    /// watcher's and an operator's) the later one reads the files after the
    /// earlier one is done, so what is in force, and what the hook heard
    /// last, is what was read last.
    reloading: Mutex<()>,
    alerts: Arc<dyn AlertSink>,
    cache_bound: Option<Duration>,
    on_reload: Option<ReloadHook>,
}

/// What a store does with a policy that a reload put in force, besides
/// holding it ([`PolicyStore::with_reload_hook`]).
pub type ReloadHook = Arc<dyn Fn(&PolicySet) + Send + Sync>;

impl std::fmt::Debug for PolicyStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PolicyStore")
            .field("dir", &self.dir)
            .finish_non_exhaustive()
    }
}

impl PolicyStore {
    /// Loads the policy directory. There is no last good policy yet, so an
    /// invalid directory is an error here.
    ///
    /// # Errors
    ///
    /// Fails when the directory does not load.
    pub fn open(
        dir: impl Into<PathBuf>,
        alerts: Arc<dyn AlertSink>,
    ) -> Result<Self, PolicyLoadError> {
        let dir = dir.into();
        let set = PolicySet::load(&dir)?;
        Ok(Self {
            dir,
            current: RwLock::new(Arc::new(set)),
            reloading: Mutex::new(()),
            alerts,
            cache_bound: None,
            on_reload: None,
        })
    }

    /// The same store, telling `hook` of every policy a reload puts in
    /// force (not of the one it opened with, nor of a reload that failed):
    /// the server names a reload's domains for the metrics with it (QA
    /// round four, obs-01). The hook hears of the policies in the order
    /// they came in force; it must not reload the store itself.
    #[must_use]
    pub fn with_reload_hook(mut self, hook: ReloadHook) -> Self {
        self.on_reload = Some(hook);
        self
    }

    /// The same store, held to the configuration's `cache.max_ttl`: the
    /// policies in force and every reload are refused when they name a
    /// longer cache lifetime (F136).
    ///
    /// # Errors
    ///
    /// Fails when the policies in force name a longer one.
    pub fn with_cache_bound(mut self, bound: Duration) -> Result<Self, PolicyLoadError> {
        self.current().check_cache_bound(&self.dir, bound)?;
        self.cache_bound = Some(bound);
        Ok(self)
    }

    /// Reads the directory and checks it as this store checks a reload.
    fn read(&self) -> Result<PolicySet, PolicyLoadError> {
        let set = PolicySet::load_over(&self.dir, Some(&self.current()))?;
        if let Some(bound) = self.cache_bound {
            set.check_cache_bound(&self.dir, bound)?;
        }
        Ok(set)
    }

    /// The directory the policy files are read from.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// A snapshot of the policy in force.
    pub fn current(&self) -> Arc<PolicySet> {
        Arc::clone(&self.current.read().unwrap_or_else(PoisonError::into_inner))
    }

    /// Reads the directory again. On success the new policy takes effect for
    /// every later [`PolicyStore::current`]. On failure the policy in force
    /// stays, an alert is raised, and the error is returned. Two reloads at
    /// the same moment run one after the other.
    ///
    /// # Errors
    ///
    /// Fails when the directory does not load; nothing changes in that case.
    pub fn reload(&self) -> Result<Arc<PolicySet>, PolicyLoadError> {
        let _alone = self
            .reloading
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match self.read() {
            Ok(set) => {
                let set = Arc::new(set);
                *self.current.write().unwrap_or_else(PoisonError::into_inner) = Arc::clone(&set);
                tracing::info!(
                    dir = %self.dir.display(),
                    domains = set.domains.domains().len(),
                    pacing_profiles = set.pacing.as_map().len(),
                    signature_rules = set.signatures.rules().len(),
                    consent_platforms = set.consent.platforms.len(),
                    "policies reloaded"
                );
                if let Some(hook) = &self.on_reload {
                    hook(&set);
                }
                Ok(set)
            }
            Err(error) => {
                self.alerts.raise(Alert::new(
                    AlertKind::PolicyReloadFailed,
                    AlertSeverity::Critical,
                    "a policy file is invalid; the last good policy stays in force",
                    serde_json::json!({
                        "file": error.path().display().to_string(),
                        "error": error.to_string(),
                    }),
                ));
                Err(error)
            }
        }
    }

    /// Starts watching the directory and reloads after every change.
    ///
    /// The directory is watched, not the files: editors and config
    /// management replace files by renaming, which a file watch would lose.
    /// Dropping the returned handle stops the watch.
    ///
    /// # Errors
    ///
    /// Fails when the operating system refuses the watch.
    pub fn watch(self: &Arc<Self>) -> Result<PolicyWatcher, WatchError> {
        let (sender, receiver) = mpsc::channel::<()>();
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                let relevant = match event {
                    Ok(event) => is_policy_change(&event),
                    // A watch error may hide a change: reload to be safe.
                    Err(_) => true,
                };
                if relevant {
                    // The receiver is gone only while the watcher shuts down.
                    let _ = sender.send(());
                }
            })
            .map_err(WatchError::from_notify)?;
        watcher
            .watch(&self.dir, RecursiveMode::NonRecursive)
            .map_err(WatchError::from_notify)?;

        let store = Arc::clone(self);
        let thread = std::thread::Builder::new()
            .name("kage-policy-watch".to_owned())
            .spawn(move || {
                // Ends when the watcher, which owns the sender, is dropped.
                while receiver.recv().is_ok() {
                    loop {
                        match receiver.recv_timeout(DEBOUNCE) {
                            Ok(()) => {}
                            Err(RecvTimeoutError::Timeout) => break,
                            Err(RecvTimeoutError::Disconnected) => return,
                        }
                    }
                    if let Err(error) = store.reload() {
                        tracing::error!(%error, "policy reload failed, keeping the last good policy");
                    }
                }
            })
            .map_err(WatchError::Thread)?;

        Ok(PolicyWatcher {
            watcher: Some(watcher),
            thread: Some(thread),
        })
    }
}

/// Whether a file system event can change what a reload would read.
fn is_policy_change(event: &notify::Event) -> bool {
    if event.kind.is_access() {
        return false;
    }
    let policy_file = |path: &PathBuf| {
        path.file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                [DOMAINS_FILE, SIGNATURES_FILE, PACING_FILE, CONSENT_FILE].contains(&name)
            })
    };
    // Events without paths (rescans, overflows) may hide a change.
    event.paths.is_empty() || event.paths.iter().any(policy_file)
}

/// Why the policy directory could not be watched.
#[derive(Debug, thiserror::Error)]
pub enum WatchError {
    /// The file system watch could not be set up.
    #[error("cannot watch the policy directory: {0}")]
    Notify(String),
    /// The reload thread could not be started.
    #[error("cannot start the policy reload thread: {0}")]
    Thread(std::io::Error),
}

impl WatchError {
    // Taken by value so it can be passed straight to `map_err`.
    #[allow(clippy::needless_pass_by_value)]
    fn from_notify(error: notify::Error) -> Self {
        Self::Notify(error.to_string())
    }
}

/// Keeps a [`PolicyStore`] watching its directory. Dropping it stops the
/// watch and waits for a reload in progress to finish.
pub struct PolicyWatcher {
    watcher: Option<RecommendedWatcher>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for PolicyWatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PolicyWatcher").finish_non_exhaustive()
    }
}

impl Drop for PolicyWatcher {
    fn drop(&mut self) {
        // Dropping the watcher drops the sender, which ends the thread.
        drop(self.watcher.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use tempfile::TempDir;

    use super::{
        DOMAINS_FILE, PACING_FILE, PolicyLoadError, PolicySet, PolicyStore, SIGNATURES_FILE,
    };
    use crate::alert::{AlertKind, AlertSeverity, AlertSink, MemoryAlertSink};
    use crate::domain::Level;
    use crate::pacing::PacingError;
    use crate::policy::PolicyError;
    use crate::policy::consent::{CONSENT_FILE, ConsentError};

    const DOMAINS: &str =
        "defaults:\n  pacing: human\ndomains:\n  example.org:\n    min_level: 3\n";
    const PACING: &str = "
human:
  gap_ms: { dist: lognormal, median: 4500, p95: 15000, min: 1500 }
  burst_pages: { min: 4, max: 14 }
  burst_break_ms: { dist: lognormal, median: 60000, p95: 240000 }
  daily_cap_per_persona_per_domain: 300
  domain_concurrency: 3
  domain_rpm: 20
";
    const SIGNATURES: &str = "
version: 1
rules:
  - { id: http-403, vendor: generic, type: http_403, outcome: forbidden, confidence: 0.5, when: { status: 403 } }
";

    fn policy_dir() -> TempDir {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join(DOMAINS_FILE), DOMAINS).unwrap();
        std::fs::write(dir.path().join(PACING_FILE), PACING).unwrap();
        std::fs::write(dir.path().join(SIGNATURES_FILE), SIGNATURES).unwrap();
        dir
    }

    fn open(dir: &Path) -> (Arc<PolicyStore>, Arc<MemoryAlertSink>) {
        let alerts = Arc::new(MemoryAlertSink::new());
        let sink: Arc<dyn AlertSink> = alerts.clone();
        let store = PolicyStore::open(dir, sink).unwrap();
        (Arc::new(store), alerts)
    }

    fn floor_of(store: &PolicyStore, host: &str) -> Level {
        store.current().domains.resolve(host).min_level
    }

    /// Polls until `condition` holds; file system events arrive when the
    /// kernel delivers them, so the tests wait for the effect, with a limit.
    fn eventually(what: &str, condition: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !condition() {
            assert!(Instant::now() < deadline, "timed out waiting until {what}");
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    #[test]
    fn a_valid_directory_loads_as_one_set() {
        let dir = policy_dir();

        let set = PolicySet::load(dir.path()).unwrap();

        assert_eq!(set.domains.domains().len(), 1);
        assert_eq!(set.pacing.names().collect::<Vec<_>>(), ["human"]);
        assert_eq!(set.signatures.rules().len(), 1);
    }

    #[test]
    fn a_missing_file_is_a_read_error_naming_the_file() {
        let dir = policy_dir();
        std::fs::remove_file(dir.path().join(SIGNATURES_FILE)).unwrap();

        let error = PolicySet::load(dir.path()).unwrap_err();

        assert!(matches!(error, PolicyLoadError::Read { .. }));
        assert_eq!(error.path(), dir.path().join(SIGNATURES_FILE));
        assert!(error.to_string().contains(SIGNATURES_FILE));
    }

    #[test]
    fn each_invalid_file_is_reported_with_its_path() {
        let dir = Path::new("policies");

        let error = PolicySet::from_yaml(dir, "domains: [", PACING, SIGNATURES).unwrap_err();
        assert!(matches!(
            error,
            PolicyLoadError::Domains {
                source: PolicyError::Parse(_),
                ..
            }
        ));
        assert_eq!(error.path(), dir.join(DOMAINS_FILE));

        let error = PolicySet::from_yaml(dir, DOMAINS, "human: 5", SIGNATURES).unwrap_err();
        assert!(matches!(
            error,
            PolicyLoadError::Pacing {
                source: PacingError::Parse(_),
                ..
            }
        ));
        assert_eq!(error.path(), dir.join(PACING_FILE));

        let error =
            PolicySet::from_yaml(dir, DOMAINS, PACING, "version: 9\nrules: []").unwrap_err();
        assert!(matches!(error, PolicyLoadError::Signatures { .. }));
        assert_eq!(error.path(), dir.join(SIGNATURES_FILE));
        assert!(error.to_string().starts_with("policies"));
    }

    #[test]
    fn a_domain_naming_an_undefined_pacing_profile_invalidates_the_set() {
        let domains = "domains:\n  example.org:\n    pacing: warp\n";

        let error = PolicySet::from_yaml(Path::new("p"), domains, PACING, SIGNATURES).unwrap_err();

        assert!(matches!(
            &error,
            PolicyLoadError::Domains { source: PolicyError::UnknownPacing { profile, .. }, .. } if profile == "warp"
        ));
    }

    #[test]
    fn opening_an_invalid_directory_fails() {
        let dir = policy_dir();
        std::fs::write(
            dir.path().join(DOMAINS_FILE),
            "defaults:\n  min_level: sideways\n",
        )
        .unwrap();
        let alerts = Arc::new(MemoryAlertSink::new());

        let sink: Arc<dyn AlertSink> = alerts.clone();
        let error = PolicyStore::open(dir.path(), sink).unwrap_err();

        assert!(matches!(error, PolicyLoadError::Domains { .. }));
        // Nothing was in force before, so there is nothing to alert about.
        assert_eq!(alerts.alerts(), []);
    }

    #[test]
    fn reload_picks_up_a_valid_change() {
        let dir = policy_dir();
        let (store, alerts) = open(dir.path());
        assert_eq!(store.dir(), dir.path());
        assert_eq!(floor_of(&store, "example.org"), Level::Human);
        let before = store.current();

        std::fs::write(
            dir.path().join(DOMAINS_FILE),
            DOMAINS.replace("min_level: 3", "min_level: 1"),
        )
        .unwrap();
        let reloaded = store.reload().unwrap();

        assert_eq!(
            reloaded.domains.resolve("example.org").min_level,
            Level::Emulated
        );
        assert_eq!(floor_of(&store, "example.org"), Level::Emulated);
        // A snapshot taken earlier keeps the policy it was taken with.
        assert_eq!(
            before.domains.resolve("example.org").min_level,
            Level::Human
        );
        assert_eq!(alerts.alerts(), []);
        assert!(format!("{store:?}").contains("PolicyStore"));
    }

    /// QA round four, obs-01: the hook hears of every policy a reload puts
    /// in force, with that policy, and of nothing else (not the one opened
    /// with, not a reload that failed).
    #[test]
    fn a_reload_hook_hears_of_each_policy_a_reload_put_in_force() {
        let dir = policy_dir();
        let sink: Arc<dyn AlertSink> = Arc::new(MemoryAlertSink::new());
        let heard: Arc<std::sync::Mutex<Vec<usize>>> = Arc::default();
        let listener = Arc::clone(&heard);
        let store = PolicyStore::open(dir.path(), sink).unwrap();
        let store = store.with_reload_hook(Arc::new(move |set: &PolicySet| {
            listener
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(set.domains.domains().len());
        }));
        let opened = store.current().domains.domains().len();
        assert_eq!(*heard.lock().unwrap(), Vec::<usize>::new());

        std::fs::write(
            dir.path().join(DOMAINS_FILE),
            format!("{DOMAINS}  added.example:\n    min_level: 2\n"),
        )
        .unwrap();
        store.reload().unwrap();
        assert_eq!(*heard.lock().unwrap(), vec![opened + 1]);

        std::fs::write(dir.path().join(DOMAINS_FILE), "domains: [broken\n").unwrap();
        assert!(store.reload().is_err());
        assert_eq!(*heard.lock().unwrap(), vec![opened + 1]);
    }

    /// Of two reloads at the same moment the later one waits for the
    /// earlier one, so the policy the hook heard of last is the one in force.
    #[test]
    fn two_reloads_at_once_run_one_after_the_other() {
        let dir = policy_dir();
        let write = |level: &str| {
            let text = DOMAINS.replace("min_level: 3", &format!("min_level: {level}"));
            std::fs::write(dir.path().join(DOMAINS_FILE), text).unwrap();
        };
        let sink: Arc<dyn AlertSink> = Arc::new(MemoryAlertSink::new());
        let heard: Arc<std::sync::Mutex<Vec<Level>>> = Arc::default();
        let listener = Arc::clone(&heard);
        let (entered, first_is_in) = std::sync::mpsc::channel();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let held = std::sync::Mutex::new(held);
        let store = PolicyStore::open(dir.path(), sink).unwrap();
        let store = Arc::new(store.with_reload_hook(Arc::new(move |set: &PolicySet| {
            let level = set.domains.resolve("example.org").min_level;
            if level == Level::Emulated {
                // The first reload stops here until the test lets it go on.
                entered.send(()).unwrap();
                held.lock().unwrap().recv().unwrap();
            }
            listener.lock().unwrap().push(level);
        })));

        write("1");
        let reload = |store: &Arc<PolicyStore>| {
            let store = Arc::clone(store);
            std::thread::spawn(move || store.reload().unwrap())
        };
        let first = reload(&store);
        first_is_in.recv().unwrap();
        write("2");
        let second = reload(&store);
        // Time for the second to overtake the first, if it could.
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(*heard.lock().unwrap(), Vec::<Level>::new());
        release.send(()).unwrap();
        first.join().unwrap();
        second.join().unwrap();

        let in_force = floor_of(&store, "example.org");
        assert_ne!(in_force, Level::Emulated);
        assert_eq!(*heard.lock().unwrap(), vec![Level::Emulated, in_force]);
    }

    #[test]
    fn an_invalid_file_keeps_the_last_good_policy_and_raises_an_alert() {
        let dir = policy_dir();
        let (store, alerts) = open(dir.path());

        std::fs::write(
            dir.path().join(DOMAINS_FILE),
            "domains:\n  example.org:\n    min_level: sideways\n",
        )
        .unwrap();
        let error = store.reload().unwrap_err();

        assert!(matches!(error, PolicyLoadError::Domains { .. }));
        assert_eq!(floor_of(&store, "example.org"), Level::Human);

        let raised = alerts.alerts();
        assert_eq!(raised.len(), 1);
        assert_eq!(raised[0].kind, AlertKind::PolicyReloadFailed);
        assert_eq!(raised[0].severity, AlertSeverity::Critical);
        assert!(
            raised[0].details["file"]
                .as_str()
                .unwrap()
                .ends_with(DOMAINS_FILE)
        );
        // The key, and not what stands there (F511).
        let said = raised[0].details["error"].as_str().unwrap();
        assert!(
            said.contains("example.org.min_level: found a text"),
            "{said}"
        );
        assert!(!said.contains("sideways"), "{said}");

        // Fixing the file brings the store back in step, with no new alert.
        std::fs::write(
            dir.path().join(DOMAINS_FILE),
            DOMAINS.replace("min_level: 3", "min_level: 1"),
        )
        .unwrap();
        store.reload().unwrap();
        assert_eq!(floor_of(&store, "example.org"), Level::Emulated);
        assert_eq!(alerts.alerts().len(), 1);

        // A domain said twice is an error (F45): the policy in force stays,
        // and the alert says on which line.
        std::fs::write(
            dir.path().join(DOMAINS_FILE),
            "domains:\n  example.org: { min_level: 3 }\n  example.org: { min_level: 1 }\n",
        )
        .unwrap();
        assert!(store.reload().is_err());
        assert_eq!(floor_of(&store, "example.org"), Level::Emulated);
        let raised = alerts.alerts();
        assert_eq!(raised.len(), 2);
        let said = raised[1].details["error"].as_str().unwrap();
        assert!(said.contains("line 3"), "{said}");
    }

    #[test]
    fn an_empty_domains_file_changes_nothing_on_a_reload() {
        let dir = policy_dir();
        let (store, alerts) = open(dir.path());
        assert_eq!(floor_of(&store, "example.org"), Level::Human);

        // A writer that truncates before it writes, and a file left with
        // nothing but comments: the floors and locks in force stay, and the
        // operator hears of it, as for the two other files (F127).
        for empty in [
            "",
            "\n  \n",
            "# rewritten soon\n---\n...\n",
            "--- # rewritten soon\n",
            "\u{feff}",
            "~\n",
            "null\n",
        ] {
            std::fs::write(dir.path().join(DOMAINS_FILE), empty).unwrap();
            let error = store.reload().unwrap_err();
            assert!(
                matches!(
                    error,
                    PolicyLoadError::Domains {
                        source: PolicyError::EmptyOnReload,
                        ..
                    }
                ),
                "{empty:?}: {error}"
            );
            assert!(error.to_string().contains("domains: {}"), "{error}");
            assert_eq!(floor_of(&store, "example.org"), Level::Human, "{empty:?}");
        }
        let raised = alerts.alerts();
        assert_eq!(raised.len(), 7);
        assert!(
            raised
                .iter()
                .all(|alert| alert.kind == AlertKind::PolicyReloadFailed)
        );

        // Every entry is cleared when the file says so.
        std::fs::write(dir.path().join(DOMAINS_FILE), "domains: {}\n").unwrap();
        let cleared = store.reload().unwrap();
        assert_eq!(cleared.domains.domains().len(), 0);
        assert_eq!(floor_of(&store, "example.org"), Level::Plain);
    }

    #[test]
    fn an_empty_domains_file_at_start_is_the_built_in_defaults() {
        let dir = policy_dir();
        std::fs::write(dir.path().join(DOMAINS_FILE), "").unwrap();

        let (store, alerts) = open(dir.path());

        assert_eq!(store.current().domains.domains().len(), 0);
        assert_eq!(alerts.alerts().len(), 0);

        // It has nothing to lose on a reload: a change of another file is
        // taken, though `domains.yaml` is empty still.
        let pacing = dir.path().join(PACING_FILE);
        let profiles = std::fs::read_to_string(&pacing).unwrap();
        std::fs::write(&pacing, format!("{profiles}\n# edited\n")).unwrap();
        store.reload().unwrap();
        assert_eq!(alerts.alerts().len(), 0);

        // Once an entry is in force, an empty file is refused again.
        std::fs::write(dir.path().join(DOMAINS_FILE), DOMAINS).unwrap();
        store.reload().unwrap();
        std::fs::write(dir.path().join(DOMAINS_FILE), "").unwrap();
        store.reload().unwrap_err();
        assert_eq!(store.current().domains.domains().len(), 1);
    }

    #[test]
    fn every_kind_of_invalid_file_keeps_the_last_good_policy() {
        let dir = policy_dir();
        let (store, alerts) = open(dir.path());

        std::fs::write(dir.path().join(PACING_FILE), "fast: {}").unwrap();
        assert!(matches!(
            store.reload(),
            Err(PolicyLoadError::Pacing { .. })
        ));
        std::fs::write(dir.path().join(PACING_FILE), PACING).unwrap();

        std::fs::write(dir.path().join(SIGNATURES_FILE), "version: 1\nrules: []\n").unwrap();
        assert!(matches!(
            store.reload(),
            Err(PolicyLoadError::Signatures { .. })
        ));
        std::fs::write(dir.path().join(SIGNATURES_FILE), SIGNATURES).unwrap();

        std::fs::remove_file(dir.path().join(DOMAINS_FILE)).unwrap();
        assert!(matches!(store.reload(), Err(PolicyLoadError::Read { .. })));

        assert_eq!(alerts.alerts().len(), 3);
        assert_eq!(floor_of(&store, "example.org"), Level::Human);
        assert_eq!(store.current().signatures.rules().len(), 1);
    }

    /// F89: the consent dialogs are a policy file of their own, which a
    /// directory may do without.
    #[test]
    fn the_consent_dialogs_are_optional_and_reloaded_with_the_rest() {
        let dir = policy_dir();
        // Without the file, no dialog is recognised and nothing fails.
        let (store, alerts) = open(dir.path());
        assert!(store.current().consent.is_empty());

        std::fs::write(
            dir.path().join(CONSENT_FILE),
            "platforms:\n  - { id: onetrust, dialog: ['#onetrust-banner-sdk'], reject: ['#r'] }\n",
        )
        .unwrap();
        let reloaded = store.reload().unwrap();
        assert_eq!(reloaded.consent.platforms[0].id, "onetrust");

        // An invalid file keeps the recognisers in force and raises the alert.
        std::fs::write(
            dir.path().join(CONSENT_FILE),
            "platforms:\n  - { id: text, dialog: ['#d'] }\n",
        )
        .unwrap();
        let error = store.reload().unwrap_err();
        assert!(matches!(
            error,
            PolicyLoadError::Consent {
                source: ConsentError::Invalid { .. },
                ..
            }
        ));
        assert_eq!(error.path(), dir.path().join(CONSENT_FILE));
        assert_eq!(store.current().consent.platforms[0].id, "onetrust");
        assert_eq!(alerts.alerts().len(), 1);

        // A file that cannot be read is no missing file.
        std::fs::remove_file(dir.path().join(CONSENT_FILE)).unwrap();
        std::fs::create_dir(dir.path().join(CONSENT_FILE)).unwrap();
        assert!(matches!(store.reload(), Err(PolicyLoadError::Read { .. })));
        std::fs::remove_dir(dir.path().join(CONSENT_FILE)).unwrap();
        assert!(store.reload().unwrap().consent.is_empty());
    }

    /// F311: as an empty `domains.yaml` (F127), an emptied file of
    /// recognisers changes nothing and is said; `{}` clears them.
    #[test]
    fn an_empty_consent_file_changes_nothing_on_a_reload() {
        const DIDOMI: &str = "platforms:\n  - { id: didomi, dialog: ['#didomi-popup'] }\n";
        const TEXT: &str = "text: { container: [cookie], reject: [reject all] }\n";
        let dir = policy_dir();
        let file = dir.path().join(CONSENT_FILE);
        std::fs::write(&file, DIDOMI).unwrap();
        let (store, alerts) = open(dir.path());
        let mut raised = 0;

        // The fallback by visible text alone is a recogniser too.
        for in_force in [DIDOMI, TEXT] {
            std::fs::write(&file, in_force).unwrap();
            let before = store.reload().unwrap().consent.clone();
            assert!(!before.is_empty());
            for empty in [
                "",
                "\n  \n",
                "# rewritten soon\n---\n...\n",
                "--- # rewritten soon\n",
                "\u{feff}",
                "~\n",
                "null\n",
            ] {
                std::fs::write(&file, empty).unwrap();
                let error = store.reload().unwrap_err();
                assert!(
                    matches!(
                        error,
                        PolicyLoadError::Consent {
                            source: ConsentError::EmptyOnReload,
                            ..
                        }
                    ),
                    "{empty:?}: {error}"
                );
                assert_eq!(error.path(), file);
                assert!(error.to_string().contains("write `{}`"), "{error}");
                assert_eq!(store.current().consent, before, "{empty:?}");
                raised += 1;
                assert_eq!(alerts.alerts().len(), raised);
            }
        }
        assert!(
            alerts
                .alerts()
                .iter()
                .all(|alert| alert.kind == AlertKind::PolicyReloadFailed)
        );

        // They are cleared when the file says so.
        std::fs::write(&file, "{}\n").unwrap();
        assert!(store.reload().unwrap().consent.is_empty());
        assert_eq!(alerts.alerts().len(), raised);
    }

    #[test]
    fn an_empty_consent_file_with_no_recogniser_in_force_is_taken() {
        let dir = policy_dir();
        let file = dir.path().join(CONSENT_FILE);
        std::fs::write(&file, "# none yet\n").unwrap();

        // At start, and on a reload that has nothing to lose: a change of
        // another file is taken, though this one is empty still.
        let (store, alerts) = open(dir.path());
        assert!(store.current().consent.is_empty());
        std::fs::write(
            dir.path().join(DOMAINS_FILE),
            DOMAINS.replace("min_level: 3", "min_level: 1"),
        )
        .unwrap();
        store.reload().unwrap();
        assert_eq!(floor_of(&store, "example.org"), Level::Emulated);
        assert_eq!(alerts.alerts(), []);

        // Once a recogniser is in force, an empty file is refused.
        std::fs::write(
            &file,
            "platforms:\n  - { id: didomi, dialog: ['#didomi-popup'] }\n",
        )
        .unwrap();
        store.reload().unwrap();
        std::fs::write(&file, "").unwrap();
        store.reload().unwrap_err();
        assert_eq!(store.current().consent.platforms.len(), 1);
    }

    #[test]
    fn the_watcher_reloads_the_consent_dialogs() {
        let dir = policy_dir();
        let (store, alerts) = open(dir.path());
        let _watcher = store.watch().unwrap();

        std::fs::write(
            dir.path().join(CONSENT_FILE),
            "look: 1s\nplatforms:\n  - { id: didomi, dialog: ['#didomi-popup'] }\n",
        )
        .unwrap();

        eventually("the new recognisers are in force", || {
            store.current().consent.platforms.len() == 1
        });
        assert_eq!(store.current().consent.look_ms(), 1000);
        assert_eq!(alerts.alerts(), []);
    }

    #[test]
    fn the_watcher_reloads_after_a_file_changes() {
        let dir = policy_dir();
        let (store, alerts) = open(dir.path());
        let watcher = store.watch().unwrap();
        assert!(format!("{watcher:?}").contains("PolicyWatcher"));

        std::fs::write(
            dir.path().join(DOMAINS_FILE),
            DOMAINS.replace("min_level: 3", "min_level: 1"),
        )
        .unwrap();

        eventually("the new policy is in force", || {
            floor_of(&store, "example.org") == Level::Emulated
        });
        assert_eq!(alerts.alerts(), []);
    }

    #[test]
    fn the_watcher_follows_a_file_replaced_by_rename() {
        let dir = policy_dir();
        let (store, _alerts) = open(dir.path());
        let _watcher = store.watch().unwrap();

        // Editors and config management write a temporary file and rename it.
        let staged = dir.path().join(".domains.yaml.tmp");
        std::fs::write(&staged, DOMAINS.replace("min_level: 3", "min_level: 1")).unwrap();
        std::fs::rename(&staged, dir.path().join(DOMAINS_FILE)).unwrap();

        eventually("the renamed file is in force", || {
            floor_of(&store, "example.org") == Level::Emulated
        });
    }

    #[test]
    fn the_watcher_keeps_the_last_good_policy_and_recovers() {
        let dir = policy_dir();
        let (store, alerts) = open(dir.path());
        let _watcher = store.watch().unwrap();

        std::fs::write(dir.path().join(DOMAINS_FILE), "defaults:\n  retries: 99\n").unwrap();
        eventually("the alert is raised", || !alerts.alerts().is_empty());
        assert_eq!(alerts.alerts()[0].kind, AlertKind::PolicyReloadFailed);
        assert_eq!(floor_of(&store, "example.org"), Level::Human);

        std::fs::write(
            dir.path().join(DOMAINS_FILE),
            DOMAINS.replace("min_level: 3", "min_level: 1"),
        )
        .unwrap();
        eventually("the fixed file is in force", || {
            floor_of(&store, "example.org") == Level::Emulated
        });
    }

    #[test]
    fn unrelated_files_do_not_trigger_a_reload() {
        let dir = policy_dir();
        let (store, alerts) = open(dir.path());
        let _watcher = store.watch().unwrap();

        // Break a policy file without the watcher seeing a policy change is
        // not possible, so prove the filter the other way round: an
        // unrelated file changes, and the store still holds the same set.
        let before = store.current();
        std::fs::write(dir.path().join("README.md"), "notes").unwrap();
        std::thread::sleep(Duration::from_millis(600));

        assert!(Arc::ptr_eq(&before, &store.current()));
        assert_eq!(alerts.alerts(), []);
    }

    #[test]
    fn dropping_the_watcher_stops_reloading() {
        let dir = policy_dir();
        let (store, _alerts) = open(dir.path());
        let watcher = store.watch().unwrap();
        drop(watcher);

        std::fs::write(
            dir.path().join(DOMAINS_FILE),
            DOMAINS.replace("min_level: 3", "min_level: 1"),
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(600));

        assert_eq!(floor_of(&store, "example.org"), Level::Human);
        // The store itself still works on demand.
        store.reload().unwrap();
        assert_eq!(floor_of(&store, "example.org"), Level::Emulated);
    }

    #[test]
    fn watching_a_missing_directory_fails() {
        let dir = policy_dir();
        let (store, _alerts) = open(dir.path());
        let path = dir.path().to_path_buf();
        drop(dir);
        assert!(!path.exists());

        let error = store.watch().unwrap_err();

        assert!(
            error
                .to_string()
                .contains("cannot watch the policy directory")
        );
    }
}
