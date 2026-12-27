//! Sessions (spec §5): handles that pin a caller's requests to one persona.
//!
//! A session id is the caller's or minted by the server, and unique per
//! API key: two keys may both call a session `checkout` and never meet. A
//! session is pinned to one persona when it is opened and never moves; it
//! ends after `sessions.idle_ttl` without use, counted from the end of its
//! last fetch and never while one is under way, `sessions.max_lifetime`
//! after it was opened, or at once when its persona is retired or, after a
//! change of `egress.mode`, belongs to the other mode (F648). An id
//! whose session has ended names a new session, on whichever persona is
//! chosen then. A key has at most `sessions.max_open_per_key` open.
//!
//! A new session goes to a persona of the mode in force that is ready
//! (active and warmed up), the one with the fewest open sessions; among
//! equals the session id decides, so that the first persona of the list is
//! not everyone's. A persona that cools gets no new sessions and its open
//! ones go on (spec §6.3).

use std::collections::HashSet;
use std::sync::Arc;

use kage_core::config::EgressMode;
use kage_core::domain::{Persona, Session, SessionId, SessionLimits};
use kage_core::ids::{ApiKeyId, PersonaId, ProxyId};
use kage_core::seed::Seed;
use kage_proxy::Clock;
use kage_store::repo::{Inserted, OpenSessions};
use kage_store::{Store, StoreError};

/// Why a session could not be opened.
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    /// The store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// No persona is ready and allowed for a new session.
    #[error("no persona is ready for a new session")]
    NoPersona,
    /// The key has as many open sessions as it may have
    /// ([`SessionLimits::max_open_per_key`]).
    #[error("the key has {open} open sessions, as many as it may have ({most})")]
    TooMany {
        /// How many it has.
        open: u64,
        /// How many it may have.
        most: u32,
    },
}

/// A session with the persona it is pinned to.
#[derive(Debug, Clone, PartialEq)]
pub struct Pinned {
    /// The session, with its use at this moment recorded.
    pub session: Session,
    /// The persona it is pinned to.
    pub persona: Persona,
    /// Whether the session was opened by this call.
    pub created: bool,
}

/// What [`Sessions::prepare`] found under a session's id.
#[derive(Debug)]
pub enum Opening {
    /// The session is open: it stays as it is, with a use recorded.
    Open(Box<Pinned>),
    /// A new session, for [`Sessions::open_prepared`] to store.
    New(Prepared),
}

/// A new session's id and the personas it may be pinned to, the best
/// first. Only [`Sessions::prepare`] makes one.
#[derive(Debug)]
pub struct Prepared {
    id: SessionId,
    ranked: Vec<Persona>,
}

/// The sessions service.
#[derive(Debug, Clone)]
pub struct Sessions {
    store: Store,
    clock: Arc<dyn Clock>,
    limits: SessionLimits,
    mode: EgressMode,
}

impl Sessions {
    /// A service over `store` with the given limits, for the personas that
    /// `mode` serves.
    pub fn new(
        store: Store,
        clock: Arc<dyn Clock>,
        limits: SessionLimits,
        mode: EgressMode,
    ) -> Self {
        Self {
            store,
            clock,
            limits,
            mode,
        }
    }

    /// The limits sessions live by.
    pub const fn limits(&self) -> SessionLimits {
        self.limits
    }

    /// A key's open session with this id, with a use recorded: its idle
    /// time starts again. `None` when there is none or it has ended.
    ///
    /// # Errors
    ///
    /// Fails when the store fails.
    pub async fn resolve(
        &self,
        key: ApiKeyId,
        id: &SessionId,
    ) -> Result<Option<Pinned>, StoreError> {
        let now = self.clock.now();
        let Some(mut session) = self.store.sessions().get(key, id).await? else {
            return Ok(None);
        };
        if session.is_expired(now) {
            self.store.sessions().delete(key, id).await?;
            return Ok(None);
        }
        // A session never outlives its persona: retiring one deletes its
        // sessions. One that is found here anyway has ended.
        // So has one whose persona is of the other `egress.mode`: nothing is
        // fetched as that persona any more, and its id is free again (F648).
        let persona = self.store.personas().get(session.persona_id).await?;
        let served = match &persona {
            Some(persona) => persona.is_live() && self.serves(persona).await?,
            None => false,
        };
        let Some(persona) = persona.filter(|_| served) else {
            self.store.sessions().delete(key, id).await?;
            return Ok(None);
        };
        session.touch(now, self.limits);
        if !self.store.sessions().touch(&session).await? {
            return Ok(None);
        }
        Ok(Some(Pinned {
            session,
            persona,
            created: false,
        }))
    }

    /// Records a use of `session` as it was found: its idle time starts again,
    /// and it ends no later than it would have. `false` when it has ended
    /// meanwhile, also when another was opened under its id.
    ///
    /// # Errors
    ///
    /// Fails when the store fails.
    pub async fn used(&self, session: &Session) -> Result<bool, StoreError> {
        let mut session = session.clone();
        session.touch(self.clock.now(), self.limits);
        self.store.sessions().touch(&session).await
    }

    /// Keeps `session` in use for as long as this is polled (F713): a use is
    /// recorded three times in its idle time, so that one that cannot be
    /// written does not end it. Returns when the session has ended.
    pub async fn keep(&self, session: &Session) {
        loop {
            tokio::time::sleep(self.limits.idle_ttl / 3).await;
            match self.used(session).await {
                Ok(true) => {}
                Ok(false) => return,
                Err(error) => {
                    tracing::debug!(session = %session.id, %error, "that a session is in use could not be written; it is tried again");
                }
            }
        }
    }

    /// Whether the mode in force serves a persona. Its proxy may be in
    /// backoff or on its way out: that ends no session (spec §6.3).
    async fn serves(&self, persona: &Persona) -> Result<bool, StoreError> {
        let proxy = self.store.proxies().get(persona.proxy_id).await?;
        Ok(proxy.is_some_and(|proxy| self.mode.serves(&proxy)))
    }

    /// The key's session with this id, opened when there is none: pinned
    /// to the ready persona with the fewest open sessions among those
    /// `allowed` lets through. Without an id the server mints one.
    ///
    /// # Errors
    ///
    /// [`SessionError::NoPersona`] when no persona is ready and allowed;
    /// [`SessionError::TooMany`] when the key has as many open sessions as
    /// it may have; fails when the store fails.
    pub async fn open(
        &self,
        key: ApiKeyId,
        id: Option<SessionId>,
        allowed: impl Fn(&Persona) -> bool,
    ) -> Result<Pinned, SessionError> {
        self.open_for(key, id, None, allowed).await
    }

    /// As [`Sessions::open`], for a host: a session that is new records
    /// `domain` (normalized by the caller; [`Session::domain`]), and its
    /// persona becomes the scout of the host's site while it is open only when
    /// the site cannot be read without one and nobody else can ask (F264). A
    /// session that was open keeps the host it had.
    ///
    /// # Errors
    ///
    /// As [`Sessions::open`].
    pub async fn open_for(
        &self,
        key: ApiKeyId,
        id: Option<SessionId>,
        domain: Option<String>,
        allowed: impl Fn(&Persona) -> bool,
    ) -> Result<Pinned, SessionError> {
        match self.prepare(key, id, allowed).await? {
            Opening::Open(pinned) => Ok(*pinned),
            Opening::New(prepared) => self.open_prepared(key, prepared, domain, |_| true).await,
        }
    }

    /// The first half of [`Sessions::open_for`], which reads and writes
    /// nothing a scout's choice reads: the key's open session with this
    /// id, or else the personas a new one may be pinned to, the ready ones of
    /// the mode in force that `allowed` lets through, fewest open sessions
    /// first. A caller that must hold something while the session is stored
    /// holds it for [`Sessions::open_prepared`] alone (review of #113).
    ///
    /// A key that has as many open sessions as it may have is refused here,
    /// before its caller does anything for the session (chooses a site's
    /// scout, F264). Nothing is held, so the count
    /// [`Sessions::open_prepared`] stores by is the one that decides.
    ///
    /// # Errors
    ///
    /// [`SessionError::TooMany`] when the key has as many open sessions as
    /// it may have; fails when the store fails.
    pub async fn prepare(
        &self,
        key: ApiKeyId,
        id: Option<SessionId>,
        allowed: impl Fn(&Persona) -> bool,
    ) -> Result<Opening, SessionError> {
        if let Some(id) = &id
            && let Some(pinned) = self.resolve(key, id).await?
        {
            return Ok(Opening::Open(Box::new(pinned)));
        }
        let id = id.unwrap_or_else(SessionId::mint);
        let now = self.clock.now();
        let most = self.limits.max_open_per_key;
        let OpenSessions { open, taken } = self.store.sessions().of_key(key, &id, now).await?;
        // Opened at this moment by another request: that session it is.
        if !taken && open >= u64::from(most) {
            return Err(SessionError::TooMany { open, most });
        }
        // Not those of the other mode, which the scheduler never chooses: the
        // pool's wait under `direct`, and the host's are retired only a moment
        // after a start under `proxies` (F648).
        let live = self.store.proxies().list_live(None).await?;
        let served: HashSet<ProxyId> = live
            .iter()
            .filter(|proxy| self.mode.serves(proxy))
            .map(|proxy| proxy.id)
            .collect();
        let mut ranked: Vec<((u64, u64), Persona)> = Vec::new();
        for persona in self.store.personas().list_live().await? {
            if !persona.is_ready() || !served.contains(&persona.proxy_id) || !allowed(&persona) {
                continue;
            }
            let load = self
                .store
                .sessions()
                .count_for_persona(persona.id, now)
                .await?;
            ranked.push(((load, tie_break(key, &id, persona.id)), persona));
        }
        ranked.sort_by_key(|(rank, _)| *rank);
        Ok(Opening::New(Prepared {
            id,
            ranked: ranked.into_iter().map(|(_, persona)| persona).collect(),
        }))
    }

    /// Stores the new session [`Sessions::prepare`] prepared, pinned to
    /// the first of its personas that is still ready, read again, and that
    /// `allowed` lets through, for `domain` ([`Session::domain`]). The
    /// same id opened at the same moment by another request is that
    /// session, whatever the key's other sessions come to.
    ///
    /// # Errors
    ///
    /// [`SessionError::NoPersona`] when no persona is left;
    /// [`SessionError::TooMany`] when the key has as many open sessions as
    /// it may have; fails when the store fails.
    pub async fn open_prepared(
        &self,
        key: ApiKeyId,
        prepared: Prepared,
        domain: Option<String>,
        allowed: impl Fn(&Persona) -> bool,
    ) -> Result<Pinned, SessionError> {
        let Prepared { id, ranked } = prepared;
        // A persona may have gone to sleep or been retired since it was
        // ranked: they are read again, at once (review of #113).
        let mut now_live: Vec<Persona> = self.store.personas().list_live().await?;
        let mut chosen = None;
        for candidate in ranked {
            if let Some(at) = now_live.iter().position(|persona| {
                persona.id == candidate.id && persona.is_ready() && allowed(persona)
            }) {
                chosen = Some(now_live.swap_remove(at));
                break;
            }
        }
        let Some(persona) = chosen else {
            return Err(SessionError::NoPersona);
        };
        let now = self.clock.now();
        let session =
            Session::open(id.clone(), key, persona.id, now, self.limits).for_domain(domain);
        let most = self.limits.max_open_per_key;
        match self.store.sessions().insert(&session, most).await? {
            Inserted::New => Ok(Pinned {
                session,
                persona,
                created: true,
            }),
            // The same id was opened at the same moment: that session it
            // is.
            Inserted::Taken => self.resolve(key, &id).await?.ok_or(SessionError::NoPersona),
            Inserted::Full { open } => Err(SessionError::TooMany { open, most }),
        }
    }

    /// Ends a session. Returns whether it existed.
    ///
    /// # Errors
    ///
    /// Fails when the store fails.
    pub async fn end(&self, key: ApiKeyId, id: &SessionId) -> Result<bool, StoreError> {
        self.store.sessions().delete(key, id).await
    }

    /// Removes every session that has ended. Returns how many.
    ///
    /// # Errors
    ///
    /// Fails when the store fails.
    pub async fn sweep(&self) -> Result<u64, StoreError> {
        self.store.sessions().delete_expired(self.clock.now()).await
    }
}

/// The order among personas with the same load: a number that depends on
/// the session and the persona only, so that it can be replayed.
fn tie_break(key: ApiKeyId, id: &SessionId, persona: PersonaId) -> u64 {
    Seed::derive(
        "session-pin",
        &[
            key.as_uuid().as_bytes(),
            id.as_str().as_bytes(),
            persona.as_uuid().as_bytes(),
        ],
    )
    .rng()
    .next_u64()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use kage_core::domain::SessionId;
    use kage_core::ids::{ApiKeyId, PersonaId};

    use super::tie_break;

    #[test]
    fn equal_personas_are_ordered_by_the_session_and_not_by_the_list() {
        let key = ApiKeyId::new();
        let personas: Vec<PersonaId> = (0..8).map(|_| PersonaId::new()).collect();
        let first_of = |id: &SessionId| {
            personas
                .iter()
                .copied()
                .min_by_key(|persona| tie_break(key, id, *persona))
                .unwrap()
        };
        let a = SessionId::new("checkout").unwrap();
        // The same session always gets the same order.
        assert_eq!(first_of(&a), first_of(&a));
        // Many sessions spread over the personas.
        let winners: BTreeSet<PersonaId> = (0..64)
            .map(|n| first_of(&SessionId::new(format!("s-{n}")).unwrap()))
            .collect();
        assert!(winners.len() >= 6, "{} personas won", winners.len());
        // Another key's session of the same name is another session.
        let other = ApiKeyId::new();
        assert_ne!(
            tie_break(key, &a, personas[0]),
            tie_break(other, &a, personas[0])
        );
    }
}
