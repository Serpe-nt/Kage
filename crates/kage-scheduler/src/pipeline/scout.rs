//! Who a site's scout is, and what keeps it from reading the site (spec
//! §14, §25). The rules of the choice are [`crate::scout`]'s.

use chrono::{DateTime, Utc};
use kage_core::domain::{Exit, Level};
use kage_core::ids::PersonaId;
use kage_core::policy::EffectivePolicy;
use kage_core::schedule::planner::PersonaView;
use kage_store::repo::HeldPersona;
use url::Url;

use super::Pipeline;
use super::landing::host_of;
use crate::error::SchedulerError;
use crate::scout::{lone_scout, pick_scout};

/// A site's new scout, given by [`Pipeline::replace_scout`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewScout {
    /// The scout the site had, when it had one that lives.
    pub previous: Option<PersonaId>,
    /// The persona that asks the site from now on.
    pub scout: PersonaId,
}

/// What a site's scout is chosen from, read while the site's choice is
/// held.
struct Candidates {
    remembered: Option<PersonaId>,
    personas: Vec<PersonaView>,
    /// Who read the site lately.
    readers: Vec<PersonaId>,
    /// Who holds a session opened for the site, the first to be taken from
    /// its sessions first.
    in_sessions: Vec<HeldPersona>,
    policy: EffectivePolicy,
}

impl Candidates {
    /// The scout by [`pick_scout`], none of `besides`. A persona
    /// whose session was opened for the site reads it as a person, and is
    /// no scout either (QA round four's F248).
    fn pick(&self, site: &str, besides: &[PersonaId], readers_needed: usize) -> Option<PersonaId> {
        self.pick_beside(|_| true, site, besides, readers_needed)
    }

    /// The scout when [`Self::pick`] finds nobody and the site cannot be
    /// read without one: a persona that holds a session for the site and
    /// has not read it. Else the sessions of one key would close the site
    /// for every key (F264). Its sessions meet `site.scout` from then on,
    /// so it is one the fewest keys hold, and the draw is as ever among
    /// those that are alike. The key with the most sessions for the site is
    /// not counted: a persona it alone holds goes first, and where it puts
    /// its sessions does not move the draw. Other keys can still raise the
    /// odds against one persona by opening sessions on all the others: any
    /// rule of fewest keys can be moved so, and the harm is one `409` for
    /// that persona's session (review of #122).
    fn pick_from_sessions(
        &self,
        site: &str,
        besides: &[PersonaId],
        readers_needed: usize,
    ) -> Option<PersonaId> {
        self.in_sessions
            .chunk_by(|one, next| one.others == next.others)
            .find_map(|alike| {
                self.pick_beside(|held| !alike.contains(held), site, besides, readers_needed)
            })
    }

    /// The scout by [`pick_scout`], none of `besides` nor of the
    /// personas in sessions that `kept` names.
    fn pick_beside(
        &self,
        kept: impl Fn(&HeldPersona) -> bool,
        site: &str,
        besides: &[PersonaId],
        readers_needed: usize,
    ) -> Option<PersonaId> {
        let mut readers = [self.readers.as_slice(), besides].concat();
        let in_sessions = self.in_sessions.iter().filter(|held| kept(held));
        readers.extend(in_sessions.map(|held| held.persona));
        pick_scout(
            site,
            self.remembered,
            &self.personas,
            &readers,
            &self.policy,
            readers_needed,
        )
    }
}

impl Pipeline {
    /// The moment after which a persona that read a site is its reader
    /// and may not scout it (`egress.scout_quarantine`): one that read it
    /// that long ago or longer may.
    pub(super) fn lately(&self) -> DateTime<Utc> {
        chrono::Duration::from_std(self.scouts.quarantine)
            .ok()
            .and_then(|quarantine| self.now().checked_sub_signed(quarantine))
            .unwrap_or(DateTime::<Utc>::MIN_UTC)
    }

    /// The scout of a site, when it has one: the persona that reads none
    /// of its pages.
    pub(super) async fn site_scout(&self, site: &str) -> Result<Option<PersonaId>, SchedulerError> {
        if let Some(known) = self.desk.scout(site) {
            return Ok(known.0);
        }
        let scout = self.backend().scout(site).await?;
        self.desk.note_scout(site, scout);
        Ok(scout)
    }

    /// The site's scout for a file no reader asks for (a sitemap): the
    /// persona that asked before, else one chosen now and remembered
    /// ([`pick_scout`]). `None` when nobody can ask. An order for the file
    /// names it as `pin` and says `scout`. `level` is that of the work that
    /// needs it: level 0 leaves by the scout's proxy where the pool has no
    /// plain exit of its own, and where [`Pipeline::needs_scout`] says it
    /// needs none, none is chosen.
    ///
    /// # Errors
    ///
    /// Fails when the backend fails.
    pub async fn scout_for(
        &self,
        url: &Url,
        readers: &[PersonaId],
        readers_needed: usize,
        level: Level,
    ) -> Result<Option<PersonaId>, SchedulerError> {
        let Some(host) = url.host_str().map(str::to_ascii_lowercase) else {
            return Ok(None);
        };
        let site = kage_crawl::site::of_host(&host);
        if !self.needs_scout(&site, level).await? {
            return Ok(None);
        }
        let exit = level == Level::Plain;
        self.choose_scout(&site, &host, (readers, readers_needed), exit)
            .await
    }

    /// Whether a file no reader asks for is asked for by the site's scout
    /// at `level`: in its browser, or at level 0 from its proxy. Not where
    /// a plain client leaves from the host or from a plain exit of the
    /// pool's own (ADR 0013): then it asks by itself.
    ///
    /// # Errors
    ///
    /// Fails when the backend fails.
    pub async fn needs_scout(&self, site: &str, level: Level) -> Result<bool, SchedulerError> {
        Ok(level != Level::Plain
            || (self.settings.plain_exit != Exit::Host
                && self.own_plain_exit(site).await?.is_none()))
    }

    /// Until when a site's scout is kept from a host because the site
    /// turned it away there: the end of its cooldown. `None` when nothing
    /// keeps it.
    ///
    /// # Errors
    ///
    /// Fails when the backend fails.
    pub async fn scout_barred(
        &self,
        scout: PersonaId,
        url: &Url,
    ) -> Result<Option<DateTime<Utc>>, SchedulerError> {
        let Some(host) = url.host_str().map(str::to_ascii_lowercase) else {
            return Ok(None);
        };
        let now = self.now();
        Ok(self
            .backend()
            .facts(&host)
            .await?
            .states
            .get(&scout)
            .and_then(|state| state.cooldown_until)
            .filter(|until| *until > now))
    }

    /// The scout of the site of `url` (spec §14). It reads none of the
    /// site's pages, and its proxy is the site's level 0 exit when the
    /// pool has no plain exit of its own (§25), so no session whose
    /// persona it is may fetch there (QA round four's pool0-04). `None`
    /// when the site has none yet, and where the scout reads the site like
    /// anybody, since there is nobody else
    /// ([`crate::scout::ScoutSettings::own_scout`]).
    ///
    /// # Errors
    ///
    /// Fails when the backend fails.
    pub async fn scout_at(&self, url: &Url) -> Result<Option<PersonaId>, SchedulerError> {
        if self.scouts.own_scout {
            return Ok(None);
        }
        let Some(host) = url
            .host_str()
            .map(|host| host.trim_end_matches('.').to_ascii_lowercase())
        else {
            return Ok(None);
        };
        self.site_scout(&kage_crawl::site::of_host(&host)).await
    }

    /// The personas that read nothing of `sites` for the address they
    /// have: the site named beside each knows it as a plain exit (F74).
    /// None where the reader is its own scout
    /// ([`crate::scout::ScoutSettings::own_scout`]): there one address does
    /// both by design.
    pub(super) async fn former_exits(
        &self,
        sites: Vec<String>,
    ) -> Result<Vec<(String, PersonaId)>, SchedulerError> {
        if self.scouts.own_scout {
            return Ok(Vec::new());
        }
        self.backend().former_exits(&sites).await
    }

    /// The personas that read nothing of the site of `url` because it knows
    /// the address they have as a plain exit (spec §25, F74): what
    /// [`Self::scout_at`] is for its scout.
    ///
    /// # Errors
    ///
    /// Fails when the backend fails.
    pub async fn former_exits_at(&self, url: &Url) -> Result<Vec<PersonaId>, SchedulerError> {
        let site = kage_crawl::site::of_host(&host_of(url));
        let former = self.former_exits(vec![site]).await?;
        Ok(former.into_iter().map(|(_, persona)| persona).collect())
    }

    /// Holds the choice of `site`'s scout: while the guard lives, the site
    /// is given no scout, and every other site may be. A new session for a
    /// host of the site is stored under it, so that the scout looked up
    /// under it ([`Self::scout_at`]) is still the scout once the session is
    /// stored, and a scout chosen after it sees the session (QA round four's
    /// F248; one lock per site since the review of #113).
    pub async fn choosing_scouts(&self, site: &str) -> tokio::sync::OwnedMutexGuard<()> {
        self.desk.choosing(site).lock_owned().await
    }

    /// What the scout of a site is chosen from now, under the policy of
    /// `host`.
    async fn candidates(&self, site: &str, host: &str) -> Result<Candidates, SchedulerError> {
        // A scout asks for a sitemap in its browser: not from an address the
        // site knows as a plain exit (F74).
        // Read after the personas: one that is ready by then is on record.
        let mut personas = self.backend().personas().await?;
        let former = self.former_exits(vec![site.to_owned()]).await?;
        personas.retain(|view| !former.iter().any(|(_, persona)| *persona == view.id));
        Ok(Candidates {
            remembered: self.backend().scout(site).await?,
            personas,
            readers: self.backend().readers(site, self.lately()).await?,
            in_sessions: self.backend().session_personas(site, self.now()).await?,
            policy: self.verdicts.policies().current().domains.resolve(host),
        })
    }

    /// Remembers the scout that was picked for a site, when it is not the
    /// one the site had.
    async fn keep_scout(
        &self,
        site: &str,
        remembered: Option<PersonaId>,
        picked: Option<PersonaId>,
    ) -> Result<(), SchedulerError> {
        if let Some(scout) = picked
            && remembered != Some(scout)
        {
            self.backend().set_scout(site, scout, self.now()).await?;
            tracing::info!(site, persona = %scout, "a site has a scout");
        }
        self.desk.note_scout(site, picked.or(remembered));
        Ok(())
    }

    /// The scout of a site as the store has it once every choice that began
    /// before is made.
    pub(super) async fn settled_scout(
        &self,
        site: &str,
    ) -> Result<Option<PersonaId>, SchedulerError> {
        let _one = self.desk.choosing(site).lock_owned().await;
        let scout = self.backend().scout(site).await?;
        self.desk.note_scout(site, scout);
        Ok(scout)
    }

    /// The scout of a site, chosen now when it has none. `exit` says that
    /// its proxy is the address the site's level 0 leaves by. Only then,
    /// where the site cannot be read at that level without a scout, is the
    /// persona of a session taken when nobody else is left.
    async fn choose_scout(
        &self,
        site: &str,
        host: &str,
        (readers, readers_needed): (&[PersonaId], usize),
        exit: bool,
    ) -> Result<Option<PersonaId>, SchedulerError> {
        let _one = self.desk.choosing(site).lock_owned().await;
        let candidates = self.candidates(site, host).await?;
        let picked = candidates
            .pick(site, readers, readers_needed)
            .or_else(|| {
                exit.then(|| candidates.pick_from_sessions(site, readers, readers_needed))
                    .flatten()
            })
            // A host with one persona has nobody else to ask.
            .or_else(|| {
                self.scouts
                    .own_scout
                    .then(|| lone_scout(&candidates.personas))
                    .flatten()
            });
        self.keep_scout(site, candidates.remembered, picked).await?;
        Ok(picked)
    }

    /// Gives a site another scout, on the operator's word (F51): while a
    /// scout is not ready, a site whose level 0 leaves by its proxy cannot be
    /// read at level 0. The new one is chosen as [`pick_scout`] chooses, for
    /// a site that needs one reader, and never the scout the site had, which
    /// reads the site like anybody from then on. The persona of a session
    /// opened for the site is taken only when the site has no scout that is
    /// ready and nobody else may ask (F264): the operator asked for one.
    /// `None`, and the site keeps the scout it has, when nobody else may ask.
    ///
    /// # Errors
    ///
    /// Fails when the backend fails.
    pub async fn replace_scout(&self, site: &str) -> Result<Option<NewScout>, SchedulerError> {
        let _one = self.desk.choosing(site).lock_owned().await;
        let mut candidates = self.candidates(site, site).await?;
        let previous = candidates.remembered.take();
        let besides: Vec<PersonaId> = previous.into_iter().collect();
        let closed = !candidates
            .personas
            .iter()
            .any(|view| Some(view.id) == previous && view.ready);
        let picked = candidates.pick(site, &besides, 1).or_else(|| {
            closed
                .then(|| candidates.pick_from_sessions(site, &besides, 1))
                .flatten()
        });
        let Some(scout) = picked else {
            return Ok(None);
        };
        self.backend().set_scout(site, scout, self.now()).await?;
        self.desk.note_scout(site, Some(scout));
        tracing::info!(site, persona = %scout, "a site has another scout, on the operator's word");
        Ok(Some(NewScout { previous, scout }))
    }
}
