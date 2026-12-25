//! What a client remembers of the assets it has fetched (spec §9): their
//! validators and how long each stays fresh, never a body.
//!
//! A returning visitor has a page's stylesheets and scripts cached: a fresh
//! one is not asked for again, a stale one is revalidated with
//! `If-None-Match` or `If-Modified-Since`. The client keeps this in memory;
//! for a persona it is also stored through an [`AssetBackend`], so that a
//! restart of Kage is not a cleared cache (F26). The stored cache is read
//! before the first fetch that wants assets, and again before the next one
//! when that failed.
//!
//! # Whose it is
//!
//! A validator is something a site handed out and gets back, so it follows
//! the rules of the cookies ([`crate::cookies`]): it belongs to one persona
//! behind one proxy, is never another's, and goes when the persona is
//! retired. A client that is no persona keeps its cache in memory only, and
//! the plain client of level 0 has none.
//!
//! # `Vary`
//!
//! An entry keeps, for every header its response's `Vary` names, a digest of
//! what its request carried, or that it carried none. Before the asset is
//! used again they are compared with the request that would be sent now, its
//! cookies included, as Firefox does. When one differs, or for `*`, the
//! entry is not used unasked: the site is asked whether it still holds, by
//! its `ETag` alone, since a date cannot tell two variants apart.
//!
//! The digest is keyed ([`DigestKey`]), and only it is kept or stored: no
//! cookie, referrer or other value of a request.
//!
//! How long an entry is fresh is the browser's rule ([`crate::asset_rules`]).
//!
//! # What is stored
//!
//! At most [`MAX_ASSETS`] assets and [`MAX_ASSET_BYTES`] of addresses and
//! validators per persona, the oldest going first, in memory and in the
//! store alike. While the store cannot be written, at most [`MAX_ASSETS`]
//! addresses more than there are entries are remembered as changed. An
//! address with a login in it, one longer than [`MAX_ASSET_URL_BYTES`], and
//! an entry with a validator that is not plain text or with one of its texts
//! too long for its column stay in memory only.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use hmac::{Hmac, KeyInit, Mac};
use http::StatusCode;
use http::header::{
    ETAG, HeaderMap, HeaderName, HeaderValue, IF_MODIFIED_SINCE, IF_NONE_MATCH, LAST_MODIFIED, VARY,
};
use jiff::Timestamp;
use kage_core::ids::{PersonaId, ProxyId};
use kage_store::repo::{
    HttpAsset, MAX_ASSET_BYTES, MAX_ASSET_POLICY_BYTES, MAX_ASSET_URL_BYTES,
    MAX_ASSET_VALIDATOR_BYTES, MAX_ASSET_VARIED_BYTES, MAX_ASSETS,
};
use kage_store::{Store, StoreError};
use sha2::Sha256;
use url::Url;
use zeroize::Zeroizing;

use crate::asset_rules::{ADDED_LATE, Policy, joined};

/// Longest a load or a save may hold a fetch up. The cache spares requests;
/// without a database the fetch goes on without it.
const BACKEND_PATIENCE: Duration = Duration::from_secs(2);

/// The key of one persona's digests: with it, and only with it, what a
/// request carried can be compared with a stored entry. Two personas that
/// send the same value have two digests of it.
#[derive(Clone, Default)]
pub struct DigestKey([u8; 32]);

impl DigestKey {
    /// The key of `persona`, derived from the master key, so that the master
    /// key itself signs nothing.
    pub fn new(master_key: &[u8; 32], persona: PersonaId) -> Self {
        let mut key = [0_u8; 32];
        if let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(master_key) {
            mac.update(b"kage-asset-vary-key-v1");
            mac.update(persona.as_uuid().as_bytes());
            key.copy_from_slice(&mac.finalize().into_bytes());
        }
        Self(key)
    }

    fn digest(&self, name: &HeaderName, value: &str) -> String {
        use fmt::Write as _;
        let mut text = String::with_capacity(32);
        if let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(&self.0) {
            mac.update(name.as_str().as_bytes());
            mac.update(b":");
            mac.update(value.as_bytes());
            for byte in &mac.finalize().into_bytes()[..16] {
                let _ = write!(text, "{byte:02x}");
            }
        }
        text
    }
}

impl fmt::Debug for DigestKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DigestKey(..)")
    }
}

/// What a response varies by: the headers its `Vary` names, with what its
/// request carried of each.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Varied {
    /// It names `*`: no request is known to be the same.
    any: bool,
    /// Each header with the digest of its value; `None`: it was not sent.
    by: Vec<(HeaderName, Option<String>)>,
}

impl Varied {
    /// What `names` were in the request that carried `sent`.
    fn of<'a>(names: impl Iterator<Item = &'a str>, sent: &HeaderMap, key: &DigestKey) -> Self {
        let mut varied = Self::default();
        for name in names.map(str::trim) {
            if name == "*" {
                varied.any = true;
            } else if let Ok(name) = HeaderName::from_bytes(name.as_bytes())
                && !varied.by.iter().any(|(known, _)| *known == name)
            {
                let digest = joined(sent, name.as_str()).map(|value| key.digest(&name, &value));
                varied.by.push((name, digest));
            }
        }
        varied
    }

    /// The same names, for the request that carried `sent`.
    fn again(&self, sent: &HeaderMap, key: &DigestKey) -> Self {
        Self {
            any: self.any,
            ..Self::of(self.by.iter().map(|(name, _)| name.as_str()), sent, key)
        }
    }

    /// Whether the response may be another one for a request that carries
    /// `sent`.
    fn differs(&self, sent: &HeaderMap, key: &DigestKey) -> bool {
        self.any
            || self.by.iter().any(|(name, before)| {
                let now = if ADDED_LATE.contains(&name.as_str()) {
                    None
                } else {
                    joined(sent, name.as_str()).map(|value| key.digest(name, &value))
                };
                now != *before
            })
    }

    /// As the store takes it: `*` and `name=digest`, a name alone for a
    /// header that was not sent. `None` when it varies by nothing.
    fn to_text(&self) -> Option<String> {
        let mut parts: Vec<String> = Vec::with_capacity(self.by.len() + 1);
        if self.any {
            parts.push("*".to_owned());
        }
        for (name, digest) in &self.by {
            parts.push(match digest {
                Some(digest) => format!("{name}={digest}"),
                None => name.to_string(),
            });
        }
        (!parts.is_empty()).then(|| parts.join(" "))
    }

    fn from_text(text: &str) -> Self {
        let mut varied = Self::default();
        for part in text.split(' ') {
            let (name, digest) = match part.split_once('=') {
                Some((name, digest)) => (name, Some(digest.to_owned())),
                None => (part, None),
            };
            if name == "*" {
                varied.any = true;
            } else if let Ok(name) = HeaderName::from_bytes(name.as_bytes()) {
                varied.by.push((name, digest));
            }
        }
        varied
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    etag: Option<HeaderValue>,
    last_modified: Option<HeaderValue>,
    /// `None`: stored, but to be revalidated every time.
    fresh_until: Option<Timestamp>,
    policy: Policy,
    varied: Varied,
    stored_at: Timestamp,
}

impl Entry {
    /// What the entry counts toward [`MAX_ASSET_BYTES`].
    fn bytes(&self, url: &str) -> usize {
        let of = |value: &Option<HeaderValue>| value.as_ref().map_or(0, HeaderValue::len);
        url.len()
            + of(&self.etag)
            + of(&self.last_modified)
            + self.policy.to_text().len()
            + self.varied.to_text().map_or(0, |text| text.len())
    }

    /// Whether the entry still spares anything.
    fn is_useful(&self, now: Timestamp) -> bool {
        self.etag.is_some()
            || (!self.varied.any
                && (self.last_modified.is_some()
                    || self.fresh_until.is_some_and(|until| until > now)))
    }

    /// The entry as the store takes it; `None` for one that is kept in
    /// memory only.
    fn stored(&self, url: &str) -> Option<HttpAsset> {
        let text = |value: &Option<HeaderValue>| match value {
            None => Some(None),
            Some(value) => value
                .to_str()
                .ok()
                .filter(|text| text.len() <= MAX_ASSET_VALIDATOR_BYTES)
                .map(|text| Some(text.to_owned())),
        };
        let parsed = Url::parse(url).ok()?;
        let policy = self.policy.to_text();
        let varied_by = self.varied.to_text();
        if url.len() > MAX_ASSET_URL_BYTES
            || policy.len() > MAX_ASSET_POLICY_BYTES
            || varied_by
                .as_ref()
                .is_some_and(|text| text.len() > MAX_ASSET_VARIED_BYTES)
            || !parsed.username().is_empty()
            || parsed.password().is_some()
        {
            return None;
        }
        Some(HttpAsset {
            url: url.to_owned(),
            host: parsed.host_str()?.to_ascii_lowercase(),
            etag: text(&self.etag)?,
            last_modified: text(&self.last_modified)?,
            fresh_until: self.fresh_until,
            policy,
            varied_by,
            stored_at: self.stored_at,
        })
    }

    fn from_stored(asset: &HttpAsset) -> Self {
        let value = |text: &Option<String>| {
            text.as_deref()
                .and_then(|text| HeaderValue::from_str(text).ok())
        };
        Self {
            etag: value(&asset.etag),
            last_modified: value(&asset.last_modified),
            fresh_until: asset.fresh_until,
            policy: Policy::from_text(&asset.policy),
            varied: asset
                .varied_by
                .as_deref()
                .map(Varied::from_text)
                .unwrap_or_default(),
            stored_at: asset.stored_at,
        }
    }
}

#[derive(Debug, Default)]
struct State {
    entries: HashMap<String, Entry>,
    bytes: usize,
    /// The addresses whose entry the store does not have as it is here,
    /// each with the number of its last change.
    changed: HashMap<String, u64>,
    changes: u64,
    /// The cache is stored too; without it nothing is marked as changed.
    stored: bool,
    /// The stored cache was not read yet: it may hold what is not here.
    unread: bool,
}

impl State {
    fn mark(&mut self, url: &str) {
        if self.stored {
            self.changes += 1;
            self.changed.insert(url.to_owned(), self.changes);
            self.trim_gone();
        }
    }

    /// Forgets the oldest addresses that have to go from the store when they
    /// are too many, which takes a long time without one. Nearly all are
    /// entries that newer ones pushed out, and those the store lets go of by
    /// itself when it gets the newer. An answer that ended an entry may be
    /// among them: its row then stays, and the next client that reads the
    /// store believes it, so it may leave out a request a browser would
    /// send while the row is fresh, or send one with its validator.
    fn trim_gone(&mut self) {
        while self.changed.len() > self.entries.len() + MAX_ASSETS {
            let Some(oldest) = self
                .changed
                .iter()
                .filter(|(url, _)| !self.entries.contains_key(*url))
                .min_by_key(|(_, mark)| **mark)
                .map(|(url, _)| url.clone())
            else {
                break;
            };
            self.changed.remove(&oldest);
        }
    }

    fn remove(&mut self, url: &str) {
        if let Some(entry) = self.entries.remove(url) {
            self.bytes -= entry.bytes(url);
            self.mark(url);
        } else if self.unread {
            self.mark(url);
        }
    }

    fn insert(&mut self, url: &str, entry: Entry) {
        self.remove(url);
        self.bytes += entry.bytes(url);
        self.entries.insert(url.to_owned(), entry);
        self.mark(url);
        self.trim();
    }

    fn trim(&mut self) {
        while self.entries.len() > MAX_ASSETS || self.bytes > MAX_ASSET_BYTES {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by(|left, right| {
                    // The store's order, so that both let go of the same.
                    (left.1.stored_at.cmp(&right.1.stored_at)).then_with(|| right.0.cmp(left.0))
                })
                .map(|(url, _)| url.clone())
            else {
                break;
            };
            self.remove(&oldest);
        }
    }

    /// Takes in what is stored, but for the addresses this cache has learnt
    /// something newer about. What spares nothing any more is left out and
    /// goes from the store at the next save.
    fn fill(&mut self, stored: Vec<HttpAsset>, now: Timestamp) {
        self.unread = false;
        for asset in stored {
            if self.entries.contains_key(&asset.url) || self.changed.contains_key(&asset.url) {
                continue;
            }
            let entry = Entry::from_stored(&asset);
            if entry.is_useful(now) {
                self.bytes += entry.bytes(&asset.url);
                self.entries.insert(asset.url, entry);
            } else {
                self.mark(&asset.url);
            }
        }
        self.trim();
    }
}

/// What the store does not have yet.
#[derive(Debug, Default)]
pub(crate) struct Changes {
    marks: Vec<(String, u64)>,
    kept: Vec<HttpAsset>,
    gone: Vec<String>,
}

/// What the client remembers about assets it has fetched: their validators
/// and how long they stay fresh. Never a body.
#[derive(Default)]
pub struct AssetCache {
    state: Mutex<State>,
    /// What the entries' digests are made with.
    key: DigestKey,
    /// Held while the stored cache is read or written: two fetches of one
    /// persona never write an older state over a newer one, nor read what
    /// the other is about to change.
    storing: tokio::sync::Mutex<()>,
}

impl fmt::Debug for AssetCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never an address, whose query may be a token.
        f.debug_struct("AssetCache")
            .field("assets", &self.len())
            .finish_non_exhaustive()
    }
}

/// What to do about an asset, given the cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CacheDecision {
    /// Still fresh: a browser would not ask.
    Fresh,
    /// Ask, with these validators.
    Revalidate(Vec<(HeaderName, HeaderValue)>),
    /// Never seen, or not cacheable: ask plainly.
    Fetch,
}

/// What the cache knows an asset by: its address without the fragment.
fn address(url: &Url) -> String {
    let mut url = url.clone();
    url.set_fragment(None);
    url.into()
}

impl AssetCache {
    /// The cache of a persona, kept in a store that was not read yet.
    pub(crate) fn stored(key: DigestKey) -> Self {
        Self {
            state: Mutex::new(State {
                stored: true,
                unread: true,
                ..State::default()
            }),
            key,
            ..Self::default()
        }
    }

    /// Reads what `backend` has of `owner`, once. When that fails or takes
    /// too long the fetch goes on without it, and the next one tries again.
    pub(crate) async fn read(&self, backend: &dyn AssetBackend, owner: AssetOwner) {
        if !self.lock().unread {
            return;
        }
        let reading = async {
            let _one_at_a_time = self.storing.lock().await;
            if self.lock().unread {
                let stored = backend.load(owner).await?;
                self.lock().fill(stored, Timestamp::now());
            }
            Ok::<(), AssetBackendError>(())
        };
        match tokio::time::timeout(BACKEND_PATIENCE, reading).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                tracing::warn!(persona = %owner.persona, %error, "the asset cache could not be loaded");
            }
            Err(_) => {
                tracing::warn!(persona = %owner.persona, "the asset cache was not loaded in time");
            }
        }
    }

    /// Saves what changed since the last save. A failure is logged and what
    /// changed stays marked, so that the next fetch tries again.
    pub(crate) async fn save(&self, backend: &dyn AssetBackend, owner: AssetOwner) {
        let saving = async {
            let _one_at_a_time = self.storing.lock().await;
            let changes = self.changes();
            if changes.marks.is_empty() {
                return Ok(());
            }
            backend.save(owner, &changes.kept, &changes.gone).await?;
            self.saved(&changes);
            Ok::<(), AssetBackendError>(())
        };
        match tokio::time::timeout(BACKEND_PATIENCE, saving).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                tracing::warn!(persona = %owner.persona, %error, "the asset cache could not be saved");
            }
            Err(_) => {
                tracing::warn!(persona = %owner.persona, "the asset cache was not saved in time");
            }
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn changes(&self) -> Changes {
        let state = self.lock();
        let mut changes = Changes::default();
        for (url, mark) in &state.changed {
            changes.marks.push((url.clone(), *mark));
            match state.entries.get(url).and_then(|entry| entry.stored(url)) {
                Some(asset) => changes.kept.push(asset),
                None => changes.gone.push(url.clone()),
            }
        }
        changes
    }

    /// The store has `changes` now; what changed again meanwhile stays
    /// marked.
    fn saved(&self, changes: &Changes) {
        let mut state = self.lock();
        for (url, mark) in &changes.marks {
            if state.changed.get(url) == Some(mark) {
                state.changed.remove(url);
            }
        }
    }

    /// What to do about an asset, whose request would carry `sent`, cookies
    /// included.
    pub(crate) fn decide(&self, url: &Url, sent: &HeaderMap, now: Timestamp) -> CacheDecision {
        let state = self.lock();
        let Some(entry) = state.entries.get(&address(url)) else {
            return CacheDecision::Fetch;
        };
        let differs = entry.varied.differs(sent, &self.key);
        if !differs && entry.fresh_until.is_some_and(|until| until > now) {
            return CacheDecision::Fresh;
        }
        let mut validators = Vec::new();
        if let Some(etag) = &entry.etag {
            validators.push((IF_NONE_MATCH, etag.clone()));
        }
        if !differs && let Some(last_modified) = &entry.last_modified {
            validators.push((IF_MODIFIED_SINCE, last_modified.clone()));
        }
        if validators.is_empty() {
            CacheDecision::Fetch
        } else {
            CacheDecision::Revalidate(validators)
        }
    }

    /// Records what a response says about an asset, whose request carried
    /// `sent`, cookies and validators included. One that is neither a `200`,
    /// a `304` nor a `410` leaves nothing to remember, and what was goes.
    ///
    /// A `410` is remembered as Firefox does it: while it is fresh the asset
    /// is not asked for, and afterwards it is asked for plainly, whatever
    /// validators the `410` had. So none is kept, and no `304` renews it.
    ///
    /// A `304` renews what is remembered: what it says anew replaces that,
    /// but for the `ETag`, which stays the stored response's. One that names
    /// another `Last-Modified` is about another response, and the entry goes.
    pub(crate) fn record(
        &self,
        url: &Url,
        sent: &HeaderMap,
        status: StatusCode,
        headers: &HeaderMap,
        now: Timestamp,
    ) {
        let url = address(url);
        let vary = joined(headers, VARY.as_str());
        let named = |vary: &str| Varied::of(vary.split(','), sent, &self.key);
        let validator = |name: HeaderName| headers.get(name).cloned();
        let mut state = self.lock();
        let gone = status == StatusCode::GONE;
        if !gone && status != StatusCode::OK && status != StatusCode::NOT_MODIFIED {
            state.remove(&url);
            return;
        }
        let mut entry = if status == StatusCode::NOT_MODIFIED {
            let modified = validator(LAST_MODIFIED);
            let Some(mut entry) = state.entries.get(&url).cloned().filter(|entry| {
                modified.is_none()
                    || entry.last_modified.is_none()
                    || modified == entry.last_modified
            }) else {
                state.remove(&url);
                return;
            };
            if entry.etag.is_none() && entry.last_modified.is_none() {
                // Nothing the request could have named: another answer came
                // meanwhile, such as a `410`, and this one does not renew it.
                return;
            }
            entry.last_modified = entry.last_modified.or(modified);
            entry.policy.update(headers);
            entry.varied = vary
                .as_deref()
                .map_or_else(|| entry.varied.again(sent, &self.key), named);
            entry
        } else {
            Entry {
                etag: validator(ETAG).filter(|_| !gone),
                last_modified: validator(LAST_MODIFIED).filter(|_| !gone),
                fresh_until: None,
                policy: Policy::of(headers),
                varied: vary.as_deref().map(named).unwrap_or_default(),
                stored_at: now,
            }
        };
        let modified = entry
            .last_modified
            .as_ref()
            .and_then(|value| value.to_str().ok());
        entry.fresh_until = entry.policy.fresh_until(status, modified, now);
        entry.stored_at = now;
        if entry.policy.may_be_stored() && entry.is_useful(now) {
            state.insert(&url, entry);
        } else {
            state.remove(&url);
        }
    }

    /// How many assets the cache remembers.
    pub fn len(&self) -> usize {
        self.lock().entries.len()
    }

    /// Whether the cache remembers nothing.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Whose cache it is: a persona behind the proxy it lives behind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AssetOwner {
    /// The proxy the client leaves through.
    pub proxy: ProxyId,
    /// The persona the client is.
    pub persona: PersonaId,
}

/// Why a cache could not be loaded or saved.
#[derive(Debug, thiserror::Error)]
pub enum AssetBackendError {
    /// The persona is retired, or lives behind another proxy: nothing of
    /// its cache is written.
    #[error("persona {0} is retired or does not live behind this proxy; nothing is kept")]
    PersonaGone(PersonaId),
    /// The store failed.
    #[error("asset store: {0}")]
    Store(#[from] StoreError),
}

/// Where the caches of personas are kept across restarts.
#[async_trait]
pub trait AssetBackend: Send + Sync + fmt::Debug {
    /// The key of the digests in `persona`'s cache, the same at every load.
    /// With another one, an entry that varies by a header it was sent with
    /// is asked for again.
    fn digest_key(&self, persona: PersonaId) -> DigestKey;

    /// What `owner` remembered; nothing for a persona that is gone.
    ///
    /// # Errors
    ///
    /// Fails when the store cannot be read.
    async fn load(&self, owner: AssetOwner) -> Result<Vec<HttpAsset>, AssetBackendError>;

    /// Adds or replaces `kept` and deletes the addresses of `gone`; the
    /// rest of the stored cache stays.
    ///
    /// # Errors
    ///
    /// Fails when the persona is gone or the store cannot be written.
    /// Nothing is written then.
    async fn save(
        &self,
        owner: AssetOwner,
        kept: &[HttpAsset],
        gone: &[String],
    ) -> Result<(), AssetBackendError>;
}

/// Caches kept in Postgres, in `http_assets`.
#[derive(Clone)]
pub struct StoreAssets {
    store: Store,
    /// Wiped when it is dropped.
    master_key: Zeroizing<[u8; 32]>,
}

impl fmt::Debug for StoreAssets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoreAssets").finish_non_exhaustive()
    }
}

impl StoreAssets {
    /// Caches in this store, their digests' keys derived from the master
    /// key.
    pub fn new(store: Store, master_key: [u8; 32]) -> Self {
        Self {
            store,
            master_key: Zeroizing::new(master_key),
        }
    }
}

#[async_trait]
impl AssetBackend for StoreAssets {
    fn digest_key(&self, persona: PersonaId) -> DigestKey {
        DigestKey::new(&self.master_key, persona)
    }

    async fn load(&self, owner: AssetOwner) -> Result<Vec<HttpAsset>, AssetBackendError> {
        Ok(self
            .store
            .http_assets()
            .list(owner.persona, owner.proxy)
            .await?)
    }

    async fn save(
        &self,
        owner: AssetOwner,
        kept: &[HttpAsset],
        gone: &[String],
    ) -> Result<(), AssetBackendError> {
        let live = self
            .store
            .http_assets()
            .save(owner.persona, owner.proxy, kept, gone)
            .await?;
        if live {
            Ok(())
        } else {
            Err(AssetBackendError::PersonaGone(owner.persona))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    use async_trait::async_trait;
    use http::StatusCode;
    use http::header::{HeaderMap, HeaderName, HeaderValue};
    use jiff::{SignedDuration, Timestamp};
    use kage_core::ids::{PersonaId, ProxyId};
    use kage_store::repo::HttpAsset;
    use url::Url;

    use super::{
        AssetBackend, AssetBackendError, AssetCache, AssetOwner, CacheDecision, DigestKey,
        MAX_ASSET_BYTES, MAX_ASSETS,
    };

    /// The master key a store of asset caches holds is wiped when it is
    /// dropped. Read by the compiler: no test can look at freed memory
    /// without `unsafe`.
    const _: fn(&super::StoreAssets) = |assets| {
        const fn wiped<T: zeroize::ZeroizeOnDrop>(_: &T) {}
        wiped(&assets.master_key);
    };

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    fn now() -> Timestamp {
        "2026-10-09T12:00:00Z".parse::<Timestamp>().unwrap()
    }

    /// Two fetches of a persona ask for one asset at once: the answer to a
    /// request made before the `410` came does not renew the `410`.
    #[test]
    fn a_late_304_does_not_renew_a_410() {
        let cache = AssetCache::default();
        let asset = url("https://example.org/app.js");
        let answered = |status: StatusCode, of: &[(&str, &str)]| {
            cache.record(&asset, &asked(), status, &headers(of), now());
        };
        let fresh = |after: i64| {
            matches!(
                cache.decide(&asset, &asked(), now() + SignedDuration::from_secs(after)),
                CacheDecision::Fresh
            )
        };
        answered(StatusCode::GONE, &[("cache-control", "max-age=60")]);
        assert!(fresh(59) && !fresh(61));
        answered(
            StatusCode::NOT_MODIFIED,
            &[("cache-control", "max-age=600"), ("etag", "\"v1\"")],
        );
        assert!(fresh(59) && !fresh(61));
    }

    /// The headers of an ordinary request for a script.
    fn asked() -> HeaderMap {
        asked_with(&[])
    }

    /// The same, with these besides or in place of its own.
    fn asked_with(changed: &[(&str, &str)]) -> HeaderMap {
        let mut sent = headers(&[
            (
                "user-agent",
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:156.0)",
            ),
            ("accept", "*/*"),
            ("accept-language", "en-US,en;q=0.9"),
            ("cookie", "visitor=7"),
            ("te", "trailers"),
        ]);
        for (name, value) in changed {
            sent.insert(
                HeaderName::from_bytes(name.as_bytes()).unwrap(),
                HeaderValue::from_str(value).unwrap(),
            );
        }
        sent
    }

    fn owner() -> AssetOwner {
        AssetOwner {
            proxy: ProxyId::new(),
            persona: PersonaId::new(),
        }
    }

    /// The cache a persona's first fetch after a start has.
    async fn started(shelf: &Shelf, owner: AssetOwner) -> AssetCache {
        let cache = AssetCache::stored(shelf.digest_key(owner.persona));
        cache.read(shelf, owner).await;
        cache
    }

    /// A backend that keeps what it is given, unless it is told to fail or
    /// never to answer.
    #[derive(Debug, Default)]
    struct Shelf {
        rows: Mutex<Vec<HttpAsset>>,
        saves: Mutex<Vec<(Vec<String>, Vec<String>)>>,
        broken: Mutex<bool>,
        silent: Mutex<bool>,
    }

    impl Shelf {
        async fn answer(&self) -> Result<(), AssetBackendError> {
            let silent = *self.silent.lock().unwrap();
            if silent {
                std::future::pending::<()>().await;
            }
            if *self.broken.lock().unwrap() {
                return Err(AssetBackendError::PersonaGone(PersonaId::new()));
            }
            Ok(())
        }

        fn take_saves(&self) -> Vec<(Vec<String>, Vec<String>)> {
            std::mem::take(&mut *self.saves.lock().unwrap())
        }
    }

    #[async_trait]
    impl AssetBackend for Shelf {
        fn digest_key(&self, persona: PersonaId) -> DigestKey {
            DigestKey::new(&[7; 32], persona)
        }

        async fn load(&self, _: AssetOwner) -> Result<Vec<HttpAsset>, AssetBackendError> {
            self.answer().await?;
            Ok(self.rows.lock().unwrap().clone())
        }

        async fn save(
            &self,
            _: AssetOwner,
            kept: &[HttpAsset],
            gone: &[String],
        ) -> Result<(), AssetBackendError> {
            self.answer().await?;
            let mut rows = self.rows.lock().unwrap();
            rows.retain(|row| {
                !gone.contains(&row.url) && !kept.iter().any(|asset| asset.url == row.url)
            });
            rows.extend_from_slice(kept);
            let mut urls: Vec<String> = kept.iter().map(|asset| asset.url.clone()).collect();
            urls.sort();
            self.saves.lock().unwrap().push((urls, gone.to_vec()));
            Ok(())
        }
    }

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.append(
                HeaderName::from_bytes(name.as_bytes()).unwrap(),
                HeaderValue::from_str(value).unwrap(),
            );
        }
        map
    }

    #[test]
    fn a_fresh_asset_is_not_asked_for_again_and_a_stale_one_is_revalidated() {
        let cache = AssetCache::default();
        let asset = url("https://www.example.org/css/main.css");
        assert_eq!(cache.decide(&asset, &asked(), now()), CacheDecision::Fetch);
        assert!(cache.is_empty());

        cache.record(
            &asset,
            &asked(),
            StatusCode::OK,
            &headers(&[
                ("cache-control", "public, max-age=600"),
                ("etag", "\"v1\""),
                ("last-modified", "Mon, 05 Oct 2026 08:00:00 GMT"),
            ]),
            now(),
        );
        assert_eq!(cache.len(), 1);
        assert_eq!(
            cache.decide(&asset, &asked(), now() + SignedDuration::from_secs(599)),
            CacheDecision::Fresh
        );

        let stale = cache.decide(&asset, &asked(), now() + SignedDuration::from_secs(600));
        let CacheDecision::Revalidate(validators) = stale else {
            panic!("a stale asset with validators is revalidated, got {stale:?}");
        };
        assert_eq!(
            validators,
            [
                (
                    http::header::IF_NONE_MATCH,
                    HeaderValue::from_static("\"v1\"")
                ),
                (
                    http::header::IF_MODIFIED_SINCE,
                    HeaderValue::from_static("Mon, 05 Oct 2026 08:00:00 GMT")
                ),
            ]
        );

        // A 304 without validators keeps the old ones and renews freshness.
        let later = now() + SignedDuration::from_secs(700);
        cache.record(
            &asset,
            &asked(),
            StatusCode::NOT_MODIFIED,
            &headers(&[("cache-control", "max-age=60")]),
            later,
        );
        assert_eq!(
            cache.decide(&asset, &asked(), later + SignedDuration::from_secs(30)),
            CacheDecision::Fresh
        );
        assert!(matches!(
            cache.decide(&asset, &asked(), later + SignedDuration::from_secs(61)),
            CacheDecision::Revalidate(validators) if validators.len() == 2
        ));
    }

    /// What the pinned browser asked for on four visits, with a restart
    /// between the second and the third, is what the cache asks for: the
    /// capture is replayed response by response
    /// (`scripts/capture-browser-cache.sh`).
    #[test]
    fn the_cache_asks_as_the_captured_browser_did() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/http-cache/firefox-156.json"
        );
        let capture: Capture =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let mut differ = Vec::new();
        for asset in &capture.assets {
            let address = url(&format!("https://{}/{}.js", asset.host, asset.asset));
            let key = DigestKey::new(&[7; 32], PersonaId::new());
            let mut cache = AssetCache::stored(key.clone());
            for (visit, seen) in capture.visits.iter().zip(&asset.visits) {
                if visit.name == "after_restart" {
                    let stored = cache.changes().kept;
                    cache = AssetCache::stored(key.clone());
                    cache.lock().fill(stored, visit.at);
                }
                let mut sent = lines(&visit.requests[&asset.host]);
                let now = seen.as_ref().map_or(visit.at, |seen| seen.at);
                let mut asks = match cache.decide(&address, &sent, now) {
                    CacheDecision::Fresh => None,
                    CacheDecision::Fetch => Some(Vec::new()),
                    CacheDecision::Revalidate(validators) => Some(validators),
                };
                if let Some(asks) = &mut asks {
                    asks.sort_by_key(|(name, _)| name.to_string());
                }
                // A check behind the page's back (`stale-while-revalidate`)
                // also has a priority and a `Cache-Control` of its own,
                // which Kage does not send.
                let expected = seen.as_ref().map(|seen| {
                    lines(&seen.added)
                        .into_iter()
                        .filter_map(|(name, value)| Some((name?, value)))
                        .filter(|(name, _)| name.as_str().starts_with("if-"))
                        .collect::<Vec<_>>()
                });
                if asks != expected {
                    differ.push(format!(
                        "{} {} {}: {asks:?}, not {expected:?}",
                        asset.host, asset.asset, visit.name
                    ));
                }
                if let Some(seen) = seen {
                    sent.extend(expected.unwrap_or_default());
                    let status = StatusCode::from_u16(seen.status).unwrap();
                    let response: Vec<_> = seen.response.clone().into_iter().collect();
                    cache.record(&address, &sent, status, &lines(&response), now);
                }
            }
        }
        assert!(differ.is_empty(), "{}", differ.join("\n"));
        assert!(capture.assets.len() > 200);
        assert_eq!(capture.visits.len(), 4);
    }

    /// `tests/fixtures/http-cache/<engine>-<major>.json`.
    #[derive(serde::Deserialize)]
    struct Capture {
        visits: Vec<CapturedVisit>,
        assets: Vec<CapturedAsset>,
    }

    #[derive(serde::Deserialize)]
    struct CapturedVisit {
        name: String,
        at: Timestamp,
        /// The headers of an ordinary request, by host.
        requests: BTreeMap<String, Vec<(String, String)>>,
    }

    #[derive(serde::Deserialize)]
    struct CapturedAsset {
        host: String,
        asset: String,
        /// What each visit asked for; `None`: it did not ask.
        visits: Vec<Option<CapturedRequest>>,
    }

    #[derive(serde::Deserialize)]
    struct CapturedRequest {
        at: Timestamp,
        added: Vec<(String, String)>,
        status: u16,
        response: BTreeMap<String, String>,
    }

    fn lines(lines: &[(String, String)]) -> HeaderMap {
        let pairs: Vec<(&str, &str)> = lines
            .iter()
            .filter(|(name, _)| !name.starts_with(':'))
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        headers(&pairs)
    }

    #[test]
    fn what_cannot_be_reused_is_not_remembered() {
        let cache = AssetCache::default();
        let asset = url("https://www.example.org/js/app.js");

        // Nothing to be fresh by and nothing to revalidate with.
        cache.record(&asset, &asked(), StatusCode::OK, &headers(&[]), now());
        assert!(cache.is_empty());
        cache.record(
            &asset,
            &asked(),
            StatusCode::OK,
            &headers(&[("cache-control", "no-cache")]),
            now(),
        );
        assert!(cache.is_empty());

        cache.record(
            &asset,
            &asked(),
            StatusCode::OK,
            &headers(&[("etag", "\"a\"")]),
            now(),
        );
        assert_eq!(cache.len(), 1);
        assert!(matches!(
            cache.decide(&asset, &asked(), now()),
            CacheDecision::Revalidate(_)
        ));
        // no-store forgets what was there.
        cache.record(
            &asset,
            &asked(),
            StatusCode::OK,
            &headers(&[("cache-control", "no-store"), ("etag", "\"b\"")]),
            now(),
        );
        assert!(cache.is_empty());
        assert_eq!(cache.decide(&asset, &asked(), now()), CacheDecision::Fetch);
    }

    #[test]
    fn the_cache_forgets_its_oldest_entry_when_it_is_full() {
        let cache = AssetCache::default();
        let fresh = headers(&[("cache-control", "max-age=600")]);
        for index in 0..MAX_ASSETS {
            cache.record(
                &url(&format!("https://www.example.org/a{index}.js")),
                &asked(),
                StatusCode::OK,
                &fresh,
                now() + SignedDuration::from_secs(i64::try_from(index).unwrap()),
            );
        }
        assert_eq!(cache.len(), MAX_ASSETS);

        let later = now() + SignedDuration::from_hours(1);
        cache.record(
            &url("https://www.example.org/new.js"),
            &asked(),
            StatusCode::OK,
            &fresh,
            later,
        );

        assert_eq!(cache.len(), MAX_ASSETS);
        assert_eq!(
            cache.decide(&url("https://www.example.org/a0.js"), &asked(), now()),
            CacheDecision::Fetch
        );
        assert_eq!(
            cache.decide(&url("https://www.example.org/new.js"), &asked(), later),
            CacheDecision::Fresh
        );
    }

    /// The byte limit holds beside the count: a persona's validators never
    /// outgrow it, and the oldest go first.
    #[test]
    fn the_cache_keeps_to_its_bytes_too() {
        let cache = AssetCache::default();
        let long = "e".repeat(1000);
        let mut last = 0;
        for index in 0..(MAX_ASSET_BYTES / 1000 + 10) {
            let at = now() + SignedDuration::from_secs(i64::try_from(index).unwrap());
            cache.record(
                &url(&format!("https://www.example.org/{index}")),
                &asked(),
                StatusCode::OK,
                &headers(&[("etag", &long)]),
                at,
            );
            last = index;
        }
        let state = cache.lock();
        let counted: usize = (state.entries.iter())
            .map(|(url, entry)| entry.bytes(url))
            .sum();
        assert_eq!(counted, state.bytes);
        assert!(state.bytes <= MAX_ASSET_BYTES, "{}", state.bytes);
        assert!(state.bytes > MAX_ASSET_BYTES - 2000, "{}", state.bytes);
        assert!(!state.entries.contains_key("https://www.example.org/0"));
        assert!(
            state
                .entries
                .contains_key(&format!("https://www.example.org/{last}"))
        );
    }

    /// What the capture has no case for: each header of `Vary` is compared
    /// by itself, and one that is back as it was matches again.
    #[test]
    fn a_response_is_used_unasked_only_for_a_request_like_its_own() {
        let asset = url("https://www.example.org/js/app.js");
        let cache = AssetCache::default();
        let kept = headers(&[
            ("cache-control", "max-age=600"),
            ("etag", "\"a\""),
            ("last-modified", "Mon, 05 Oct 2026 08:00:00 GMT"),
            ("vary", "Accept-Encoding, cookie"),
            ("vary", "User-Agent, X-Device, not a name"),
        ]);
        cache.record(&asset, &asked(), StatusCode::OK, &kept, now());
        assert_eq!(cache.decide(&asset, &asked(), now()), CacheDecision::Fresh);
        let by_etag = CacheDecision::Revalidate(vec![(
            http::header::IF_NONE_MATCH,
            HeaderValue::from_static("\"a\""),
        )]);
        let mut without = asked();
        without.remove("cookie");
        for other in [
            asked_with(&[("cookie", "visitor=8")]),
            without,
            asked_with(&[("user-agent", "another")]),
            asked_with(&[("x-device", "1")]),
        ] {
            assert_eq!(cache.decide(&asset, &other, now()), by_etag, "{other:?}");
        }
        // What it does not name may be anything.
        let elsewhere = asked_with(&[("accept", "image/*"), ("referer", "https://b.example/")]);
        assert_eq!(
            cache.decide(&asset, &elsewhere, now()),
            CacheDecision::Fresh
        );
        // A fragment names no other asset.
        let part = url("https://www.example.org/js/app.js#part");
        assert_eq!(cache.decide(&part, &asked(), now()), CacheDecision::Fresh);

        // A 304 that says nothing of it is about the request it answered.
        let moved = asked_with(&[("cookie", "visitor=8")]);
        cache.record(
            &asset,
            &moved,
            StatusCode::NOT_MODIFIED,
            &headers(&[]),
            now(),
        );
        assert_eq!(cache.decide(&asset, &moved, now()), CacheDecision::Fresh);
        assert_eq!(cache.decide(&asset, &asked(), now()), by_etag);
    }

    /// Nothing a request carried is kept but a digest, and no two personas'
    /// digests of one value are the same.
    #[test]
    fn what_a_request_carried_is_kept_as_a_digest_of_its_persona() {
        let asset = url("https://www.example.org/js/app.js");
        let vary = headers(&[("etag", "\"a\""), ("vary", "Cookie, Referer")]);
        let sent = asked_with(&[
            ("cookie", "visitor=s3cret"),
            ("referer", "https://www.example.org/?token=t0ken"),
        ]);
        let stored = |persona: PersonaId, master_key: [u8; 32]| {
            let cache = AssetCache::stored(DigestKey::new(&master_key, persona));
            cache.record(&asset, &sent, StatusCode::OK, &vary, now());
            let state = format!("{:?}", cache.lock());
            let shown = format!("{cache:?} {:?} {state}", cache.key);
            assert!(
                !shown.contains("s3cret") && !shown.contains("t0ken"),
                "{shown}"
            );
            cache.changes().kept.remove(0).varied_by.unwrap()
        };
        let one = PersonaId::new();
        let text = stored(one, [7; 32]);
        assert_eq!(text, stored(one, [7; 32]));
        assert_ne!(text, stored(PersonaId::new(), [7; 32]));
        assert_ne!(text, stored(one, [8; 32]));
        assert_eq!(text.len(), "cookie= referer=".len() + 2 * 32, "{text}");
        assert!(
            !text.contains("s3cret") && !text.contains("t0ken"),
            "{text}"
        );
    }

    /// Only what changed is written, once; a save that failed is made up
    /// for by the next, and what the site no longer lets be kept goes.
    #[tokio::test]
    async fn a_save_writes_what_changed_and_a_failed_one_is_made_up_for() {
        let shelf = Shelf::default();
        let owner = owner();
        let cache = started(&shelf, owner).await;
        let (a, b) = (
            url("https://www.example.org/a.js"),
            url("https://www.example.org/b.js"),
        );
        let etag = headers(&[("etag", "\"1\"")]);
        for asset in [&a, &b] {
            cache.record(asset, &asked(), StatusCode::OK, &etag, now());
        }
        cache.save(&shelf, owner).await;
        cache.save(&shelf, owner).await;
        assert_eq!(
            shelf.take_saves(),
            [(vec![a.to_string(), b.to_string()], vec![])]
        );

        *shelf.broken.lock().unwrap() = true;
        cache.record(&a, &asked(), StatusCode::OK, &etag, now());
        let forbidden = headers(&[("cache-control", "no-store"), ("etag", "\"2\"")]);
        cache.record(&b, &asked(), StatusCode::OK, &forbidden, now());
        cache.save(&shelf, owner).await;
        assert_eq!(shelf.take_saves(), []);
        *shelf.broken.lock().unwrap() = false;
        cache.save(&shelf, owner).await;
        assert_eq!(
            shelf.take_saves(),
            [(vec![a.to_string()], vec![b.to_string()])]
        );

        // What changed while a save was under way is the next one's.
        cache.record(&a, &asked(), StatusCode::OK, &etag, now());
        let under_way = cache.changes();
        cache.record(&a, &asked(), StatusCode::OK, &forbidden, now());
        cache.saved(&under_way);
        cache.save(&shelf, owner).await;
        assert_eq!(shelf.take_saves(), [(vec![], vec![a.to_string()])]);
        assert_eq!(*shelf.rows.lock().unwrap(), []);
    }

    /// A stored cache that does not answer is an empty one, after a bounded
    /// wait, and one that could not be read still loses what the site says
    /// must not be kept.
    #[tokio::test(start_paused = true)]
    async fn a_store_that_does_not_answer_holds_nothing_up_for_long() {
        let shelf = Shelf::default();
        let owner = owner();
        let asset = url("https://www.example.org/a.js");
        let etag = headers(&[("etag", "\"1\"")]);
        let before = started(&shelf, owner).await;
        before.record(&asset, &asked(), StatusCode::OK, &etag, now());
        before.save(&shelf, owner).await;
        assert_eq!(shelf.take_saves().len(), 1);

        *shelf.silent.lock().unwrap() = true;
        let since = tokio::time::Instant::now();
        let cache = started(&shelf, owner).await;
        assert!(cache.is_empty());
        cache.record(&asset, &asked(), StatusCode::OK, &etag, now());
        cache.save(&shelf, owner).await;
        assert_eq!(since.elapsed(), super::BACKEND_PATIENCE * 2);

        *shelf.silent.lock().unwrap() = false;
        *shelf.broken.lock().unwrap() = true;
        let cache = started(&shelf, owner).await;
        *shelf.broken.lock().unwrap() = false;
        let forbidden = headers(&[("cache-control", "no-store")]);
        cache.record(&asset, &asked(), StatusCode::OK, &forbidden, now());
        cache.save(&shelf, owner).await;
        assert_eq!(*shelf.rows.lock().unwrap(), []);
    }

    /// A cache that could not be read is read before the next fetch: what
    /// was stored is there again, but for what was learnt meanwhile.
    #[tokio::test]
    async fn a_cache_that_could_not_be_read_is_read_the_next_time() {
        let shelf = Shelf::default();
        let owner = owner();
        let at = |name: &str| url(&format!("https://www.example.org/{name}.js"));
        let tagged = |tag: &str| headers(&[("etag", tag)]);
        let before = started(&shelf, owner).await;
        for name in ["kept", "renewed", "forbidden"] {
            before.record(&at(name), &asked(), StatusCode::OK, &tagged("\"1\""), now());
        }
        before.save(&shelf, owner).await;

        *shelf.broken.lock().unwrap() = true;
        let cache = started(&shelf, owner).await;
        assert!(cache.is_empty());
        let no_store = headers(&[("cache-control", "no-store")]);
        let (renewed, forbidden) = (at("renewed"), at("forbidden"));
        cache.record(&renewed, &asked(), StatusCode::OK, &tagged("\"2\""), now());
        cache.record(&forbidden, &asked(), StatusCode::OK, &no_store, now());
        cache.save(&shelf, owner).await;
        *shelf.broken.lock().unwrap() = false;

        cache.read(&shelf, owner).await;
        let asks = |name: &str| match cache.decide(&at(name), &asked(), now()) {
            CacheDecision::Revalidate(validators) => validators[0].1.to_str().unwrap().to_owned(),
            other => format!("{other:?}"),
        };
        assert_eq!(asks("kept"), "\"1\"");
        assert_eq!(asks("renewed"), "\"2\"");
        assert_eq!(asks("forbidden"), "Fetch");
        cache.save(&shelf, owner).await;
        assert_eq!(shelf.rows.lock().unwrap().len(), 2);
        // Read once: the store is not asked again.
        *shelf.broken.lock().unwrap() = true;
        cache.read(&shelf, owner).await;
        assert_eq!(cache.len(), 2);
    }

    /// While nothing can be saved the marks stay bounded too, and a cache
    /// that is not stored has none.
    #[test]
    fn what_has_to_go_from_the_store_is_bounded() {
        let stored = AssetCache::stored(DigestKey::default());
        let alone = AssetCache::default();
        let etag = headers(&[("etag", "\"1\"")]);
        for index in 0..2 * MAX_ASSETS + 10 {
            let asset = url(&format!("https://www.example.org/{index}"));
            let at = now() + SignedDuration::from_secs(i64::try_from(index).unwrap());
            for cache in [&stored, &alone] {
                cache.record(&asset, &asked(), StatusCode::OK, &etag, at);
            }
        }
        assert!(alone.lock().changed.is_empty());
        let changes = stored.changes();
        assert_eq!(changes.kept.len(), MAX_ASSETS);
        assert_eq!(changes.gone.len(), MAX_ASSETS);
        assert!(
            !changes
                .gone
                .contains(&"https://www.example.org/9".to_owned())
        );

        // Nor by answers that leave nothing, while nothing could be read.
        let unread = AssetCache::stored(DigestKey::default());
        let no_store = headers(&[("cache-control", "no-store")]);
        for index in 0..MAX_ASSETS + 10 {
            let asset = url(&format!("https://www.example.org/{index}"));
            unread.record(&asset, &asked(), StatusCode::OK, &no_store, now());
        }
        assert_eq!(unread.lock().changed.len(), MAX_ASSETS);
    }

    #[tokio::test]
    async fn what_is_stored_comes_back_and_what_spares_nothing_is_let_go() {
        let shelf = Shelf::default();
        let owner = owner();
        let day = SignedDuration::from_hours(24);
        let written = started(&shelf, owner).await;
        let record = |at: &str, pairs: &[(&str, &str)], when| {
            written.record(&url(at), &asked(), StatusCode::OK, &headers(pairs), when);
        };
        let today = Timestamp::now();
        record(
            "https://www.example.org/fresh.js?v=1",
            &[("cache-control", "max-age=600"), ("vary", "Accept")],
            today,
        );
        record(
            "https://www.example.org/stale.js",
            &[
                ("etag", "\"s\""),
                ("last-modified", "Mon, 05 Oct 2026 08:00:00 GMT"),
                ("cache-control", "max-age=60"),
            ],
            today - day,
        );
        record(
            "https://www.example.org/over.js",
            &[("cache-control", "max-age=60")],
            today - day,
        );
        // In memory only: a login in the address, an address and a validator
        // too long for a row, a validator that is not text.
        let memory_only = [
            "https://user:pass@www.example.org/a.js".to_owned(),
            format!("https://www.example.org/{}", "p".repeat(2048)),
        ];
        for at in &memory_only {
            record(at, &[("etag", "\"m\"")], today);
        }
        let long = "e".repeat(1025);
        record("https://www.example.org/long", &[("etag", &long)], today);
        let mut latin = HeaderMap::new();
        latin.insert("etag", HeaderValue::from_bytes(b"\"\xe9\"").unwrap());
        let odd = url("https://www.example.org/odd");
        written.record(&odd, &asked(), StatusCode::OK, &latin, today);
        assert_eq!(written.len(), 7);
        written.save(&shelf, owner).await;
        assert_eq!(shelf.rows.lock().unwrap().len(), 3);
        assert!((shelf.rows.lock().unwrap().iter()).all(|row| row.host == "www.example.org"));
        shelf.take_saves();

        let read = started(&shelf, owner).await;
        assert_eq!(read.len(), 2);
        let fresh = url("https://www.example.org/fresh.js?v=1");
        assert_eq!(read.decide(&fresh, &asked(), today), CacheDecision::Fresh);
        let image = asked_with(&[("accept", "image/*")]);
        assert_eq!(read.decide(&fresh, &image, today), CacheDecision::Fetch);
        assert!(matches!(
            read.decide(&url("https://www.example.org/stale.js"), &asked(), today),
            CacheDecision::Revalidate(validators) if validators.len() == 2
        ));
        read.save(&shelf, owner).await;
        assert_eq!(
            shelf.take_saves(),
            [(vec![], vec!["https://www.example.org/over.js".to_owned()])]
        );
        // Nothing the cache says of itself names an address.
        assert!(!format!("{read:?}").contains("example"), "{read:?}");
    }
}
