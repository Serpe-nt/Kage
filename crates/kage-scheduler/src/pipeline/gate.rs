//! `robots.txt` on the way of a fetch (spec §14): what the site's file
//! says of the address before anything is asked of the site, and the
//! scout that asks for the file. The rules are [`crate::robots`]'s.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use kage_core::domain::{Exit, Level, RobotsVerdict};
use kage_core::ids::{PersonaId, RequestId};
use kage_core::outcome::Outcome;
use kage_core::policy::{EffectivePolicy, RobotsMode};
use kage_core::schedule::planner::{PersonaView, Refusal};
use kage_core::schedule::politeness::Courtesy;
use kage_core::schedule::queue::Priority;
use kage_store::repo::{HeldPersona, RobotsCacheEntry};
use url::Url;

use super::landing::host_of;
use super::{Course, Deferred, FetchOrder, FetchReport, Overflow, Pipeline, Ran, Stop, stopped};
use crate::error::{SchedulerError, caught};
use crate::executor::{Arrival, AttemptOutput, REDIRECT_DENIED};
use crate::metrics;
use crate::robots::{self, Answer, Known, RobotsWish, Standing};
use crate::scheduler::Refused;

/// The `reason` of a fetch whose site enforces a `robots.txt` that could
/// not be had.
pub const ROBOTS_UNAVAILABLE: &str = "robots_unavailable";

/// The `reason` of a fetch whose site enforces its `robots.txt` and has
/// nobody who could ask for it: every persona that could has read the
/// site, whether in a session or not.
pub const ROBOTS_NO_SCOUT: &str = "robots_no_scout";

/// How long a fetch whose scout could not ask (its proxy, the sidecar)
/// is put off: nothing was asked of the site, and nothing is kept.
const NOT_ASKED_WAIT: Duration = Duration::from_mins(1);

/// How long a scout that follows up a reported verdict waits for its turn
/// before it leaves it to the next fetch of the origin.
const FOLLOW_UP_PATIENCE: Duration = Duration::from_mins(10);

/// What `robots.txt` means for a fetch that is about to be attempted.
#[derive(Debug)]
pub(super) enum Gate {
    /// Nothing stands in its way.
    Open,
    /// It ends `robots_denied`: a rule of the file disallows the address
    /// (`None`), the request's wish and the policy cannot both be had, or
    /// its redirects led to more files than it asks for.
    Denied(Option<&'static str>),
    /// A redirect led to an address that a `deny` pattern of the request's
    /// crawl names: it ends `provider_error`, `redirect_denied` (F53).
    Listed,
    /// The site's file is enforced and what it says cannot be had now: a
    /// job waits, a caller that waits for its page is told
    /// `robots_denied`.
    Unavailable {
        /// The `reason`.
        reason: &'static str,
        /// When it is worth asking again.
        retry_at: Option<DateTime<Utc>>,
    },
    /// The scout was refused by the scheduler as the page itself would
    /// have been.
    Refused(Refused),
    /// The stop signal came while the scout waited.
    Stopped,
}

impl Gate {
    /// What a request ends with that this gate stops: its outcome, the
    /// reason, and when it is worth asking again. `None` for a gate that is
    /// open, or that the stop signal left undecided.
    pub(super) fn ending(&self) -> Option<(Outcome, Option<String>, Option<DateTime<Utc>>)> {
        match self {
            Self::Open | Self::Stopped => None,
            Self::Denied(reason) => Some((Outcome::RobotsDenied, reason.map(str::to_owned), None)),
            Self::Listed => Some((
                Outcome::ProviderError,
                Some(REDIRECT_DENIED.to_owned()),
                None,
            )),
            Self::Unavailable { reason, retry_at } => {
                Some((Outcome::RobotsDenied, Some((*reason).to_owned()), *retry_at))
            }
            Self::Refused(refused) => Some((
                Outcome::ProviderError,
                Some(refused.reason.as_str().to_owned()),
                refused.retry_at,
            )),
        }
    }
}

/// Which address of a request a gate is of.
#[derive(Debug, Clone, Copy)]
pub(super) enum Whose<'a> {
    /// The one the request asks for.
    Own,
    /// A later `goto` of a flow (F101).
    Goto(&'a Url),
    /// One a redirect led to (F53).
    Hop(&'a Url),
}

impl Whose<'_> {
    /// The verdict as the result reports it: one of another address than
    /// the request's own says which.
    fn says(self, verdict: RobotsVerdict) -> RobotsVerdict {
        match self {
            Self::Own => verdict,
            Self::Goto(url) | Self::Hop(url) => verdict.about(url),
        }
    }
}

/// The gate of an address whose enforced file cannot be had now. The
/// page is refused (a job's waits), and what its result reports of the
/// file is never `allowed` beside that refusal: whether the file is kept
/// as unreachable, or could not be asked for at all (no scout, or an
/// attempt that failed before the site had a say), it disallows the
/// address until it is asked for again (RFC 9309 §2.3.1.4; QA round
/// three's level0-04, round four's pool0-01).
fn unavailable(
    course: &mut Course,
    whose: Whose<'_>,
    reason: &'static str,
    retry_at: Option<DateTime<Utc>>,
) -> Gate {
    course.robots = Some(whose.says(robots::unreachable()));
    Gate::Unavailable { reason, retry_at }
}

/// Whether the site answered a scout that the file is what it was.
fn not_modified(report: &FetchReport) -> bool {
    !report.outcome.is_block()
        && report
            .last
            .as_ref()
            .is_some_and(|last| last.status == Some(304) && last.courtesy != Courtesy::NotTheSite)
}

/// What a crawl is told about an address before it asks for it.
#[derive(Debug, Clone, PartialEq)]
pub enum Peek {
    /// Ask for it: nothing known speaks against it. What its fetch finds
    /// out stands in its result.
    Go,
    /// The site's file is enforced and disallows it.
    Denied(RobotsVerdict),
}

/// What came of reading a site's `robots.txt` for somebody who waits for
/// it (a crawl that takes its sitemaps from it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RobotsRead {
    /// The file was read, or there is none: the sitemaps it names, as
    /// written.
    Read {
        /// Whether the origin has a file.
        found: bool,
        /// Its `Sitemap:` lines.
        sitemaps: Vec<String>,
    },
    /// The site's policy does not have the file asked for.
    NotAsked,
    /// The file could not be had, and is asked for again after `until`.
    Unreachable {
        /// When.
        until: DateTime<Utc>,
    },
    /// Nobody can ask: every persona that could has read the site.
    NoScout,
    /// The scout cannot ask now.
    Later(Deferred),
    /// The stop signal came first.
    Stopped,
}

/// Who waits for a site's file and what its scout may be.
#[derive(Debug, Clone)]
pub struct ScoutNeed {
    /// Personas that read the site for the caller and so cannot scout it,
    /// besides those the store knows as its readers.
    pub readers: Vec<PersonaId>,
    /// How many personas the caller needs to read the site.
    pub readers_needed: usize,
    /// Whose work the scout's request is.
    pub priority: Priority,
    /// How long the scout waits for its turn before it would rather be
    /// told when to come back; `None` waits as long as it takes.
    pub patience: Option<Duration>,
    /// The level of the work that waits for the file (spec §25): a plain
    /// client's file is asked for by the plain client, from the site's
    /// plain exit; any other by the scout's browser, as a person who
    /// typed its address.
    pub level: Level,
}

/// A site's new scout, given by [`Pipeline::replace_scout`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewScout {
    /// The scout the site had, when it had one that lives.
    pub previous: Option<PersonaId>,
    /// The persona that asks the site from now on.
    pub scout: PersonaId,
}

/// One request for an origin's `robots.txt`.
#[derive(Debug)]
pub(super) struct Call {
    origin: String,
    site: String,
    host: String,
    file: Url,
    need: ScoutNeed,
    give_up_at: Option<DateTime<Utc>>,
    /// Whether a job's fetch waits for the file: the scout's request is
    /// then a job's too, deferred by what only says "not now" and given
    /// back at a stop, as the fetch is.
    job: bool,
    overflowed: Option<Overflow>,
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
    /// The scout by [`robots::pick_scout`], none of `besides`. A persona
    /// whose session was opened for the site reads it as a person, and is
    /// no scout either (QA round four's F248).
    fn pick(&self, site: &str, besides: &[PersonaId], readers_needed: usize) -> Option<PersonaId> {
        self.pick_beside(|_| true, site, besides, readers_needed)
    }

    /// The scout when [`Self::pick`] finds nobody and the site cannot be
    /// read without one: a persona that holds a session for the site and
    /// has not read it. Else the sessions of one key would close the site
    /// for every key (F264). Its sessions meet `robots.scout` from then on,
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

    /// The scout by [`robots::pick_scout`], none of `besides` nor of the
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
        robots::pick_scout(
            site,
            self.remembered,
            &self.personas,
            &readers,
            &self.policy,
            readers_needed,
        )
    }
}

/// What came of a [`Call`].
enum Asked {
    Known(Arc<Known>),
    NoScout,
    Refused(Refused),
    /// The attempt failed before the site had a say.
    NoAnswer,
    Stopped,
}

/// The scout's request under way. Named, and boxed: the scout's fetch is
/// a run of the pipeline inside a run of the pipeline.
type Asking<'a> = Pin<Box<dyn Future<Output = Result<Asked, SchedulerError>> + Send + 'a>>;

impl Pipeline {
    fn later(&self, wait: Duration) -> Option<DateTime<Utc>> {
        chrono::Duration::from_std(wait)
            .ok()
            .and_then(|wait| self.now().checked_add_signed(wait))
    }

    /// The moment after which a persona that read a site is its reader
    /// and may not scout it (`robots.scout_quarantine`): one that read it
    /// that long ago or longer may.
    pub(super) fn lately(&self) -> DateTime<Utc> {
        chrono::Duration::from_std(self.robots.scout_quarantine)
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

    /// What is kept of an origin's file, however old.
    async fn robots_known(&self, origin: &str) -> Result<Option<Arc<Known>>, SchedulerError> {
        if let Some(known) = self.desk.known(origin) {
            return Ok(Some(known));
        }
        let Some(entry) = self.backend().robots(origin).await? else {
            self.desk.forget(origin);
            return Ok(None);
        };
        // The row as it was read before is not read again.
        let known = self
            .desk
            .held(origin)
            .filter(|held| {
                held.fetched_at == entry.fetched_at && held.expires_at == entry.expires_at
            })
            .unwrap_or_else(|| Arc::new(Known::of(&entry)));
        Ok(Some(self.desk.keep(origin, known, self.now())))
    }

    /// What is kept of an origin's file and still stands.
    pub(super) async fn robots_fresh(
        &self,
        origin: &str,
    ) -> Result<Option<Arc<Known>>, SchedulerError> {
        let now = self.now();
        Ok(self
            .robots_known(origin)
            .await?
            .filter(|known| known.fresh(now)))
    }

    /// The site's scout for a file no reader asks for (its `robots.txt`,
    /// a sitemap): the persona that asked before, else one chosen now and
    /// remembered ([`robots::pick_scout`]). `None` when nobody can ask.
    /// An order for the file names it as `pin` and says `scout`. `level` is
    /// that of the work that needs it: level 0 leaves by the scout's proxy
    /// where the pool has no plain exit of its own, so it needs a scout
    /// whatever the site's policy says of the file (F264), and where
    /// [`Pipeline::needs_scout`] says it needs none, none is chosen.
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
    /// when the site has none yet, and where the scout reads the site
    /// like anybody (`robots.own_scout`: nobody else could ask).
    ///
    /// # Errors
    ///
    /// Fails when the backend fails.
    pub async fn scout_at(&self, url: &Url) -> Result<Option<PersonaId>, SchedulerError> {
        if self.robots.own_scout {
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
    /// None where the reader is its own scout ([`RobotsSettings::own_scout`]):
    /// there one address does both by design.
    pub(super) async fn former_exits(
        &self,
        sites: Vec<String>,
    ) -> Result<Vec<(String, PersonaId)>, SchedulerError> {
        if self.robots.own_scout {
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
    /// under it ([`Self::scout_for_session`]) is still the scout once the
    /// session is stored, and a scout chosen after it sees the session (QA
    /// round four's F248; one lock per site since the review of #113).
    pub async fn choosing_scouts(&self, site: &str) -> tokio::sync::OwnedMutexGuard<()> {
        self.desk.choosing(site).lock_owned().await
    }

    /// The scout of the site of `host` for a new session that would be
    /// `reader`'s, under the guard of [`Self::choosing_scouts`] for that
    /// site: the one it has ([`Self::scout_at`]), and where the host's
    /// policy enforces the file and the site has none that lives, one chosen
    /// now, before the session takes a persona from the choice (F264).
    /// Another one than `reader` while there is one; `reader` when nobody
    /// else can ask, and the session goes to another persona. Never the
    /// persona of an open session.
    ///
    /// # Errors
    ///
    /// Fails when the backend fails.
    pub async fn scout_for_session(
        &self,
        _choosing: &tokio::sync::OwnedMutexGuard<()>,
        host: &str,
        reader: PersonaId,
    ) -> Result<Option<PersonaId>, SchedulerError> {
        if self.robots.own_scout {
            return Ok(None);
        }
        let site = kage_crawl::site::of_host(host);
        let policy = self.verdicts.policies().current().domains.resolve(host);
        if policy.robots != RobotsMode::Enforce {
            return self.site_scout(&site).await;
        }
        let candidates = self.candidates(&site, host).await?;
        let picked = candidates
            .pick(&site, &[reader], 1)
            .or_else(|| candidates.pick(&site, &[], 1));
        self.keep_scout(&site, candidates.remembered, picked)
            .await?;
        Ok(picked)
    }

    /// What the scout of a site is chosen from now, under the policy of
    /// `host`.
    async fn candidates(&self, site: &str, host: &str) -> Result<Candidates, SchedulerError> {
        // A scout asks in its browser: not from an address the site knows
        // as a plain exit (F74).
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
    /// its proxy is the address the site's level 0 leaves by. Only where
    /// the site cannot be read without a scout, at level 0 by such an exit
    /// and at any level where the policy enforces the file, is the persona
    /// of a session taken when nobody else is left.
    async fn choose_scout(
        &self,
        site: &str,
        host: &str,
        (readers, readers_needed): (&[PersonaId], usize),
        exit: bool,
    ) -> Result<Option<PersonaId>, SchedulerError> {
        let _one = self.desk.choosing(site).lock_owned().await;
        let candidates = self.candidates(site, host).await?;
        let needed = exit || candidates.policy.robots == RobotsMode::Enforce;
        let picked = candidates
            .pick(site, readers, readers_needed)
            .or_else(|| {
                needed
                    .then(|| candidates.pick_from_sessions(site, readers, readers_needed))
                    .flatten()
            })
            // A host with one persona has nobody else to ask.
            .or_else(|| {
                self.robots
                    .own_scout
                    .then(|| robots::lone_scout(&candidates.personas))
                    .flatten()
            });
        self.keep_scout(site, candidates.remembered, picked).await?;
        Ok(picked)
    }

    /// Gives a site another scout, on the operator's word (F51): a scout
    /// that is not ready closes a site that enforces its file until it is
    /// back or retired. The new one is chosen as [`robots::pick_scout`]
    /// chooses, for a site that needs one reader, and never the scout the
    /// site had, which reads the site like anybody once it has asked it.
    /// The persona of a session opened for the site is taken only when the
    /// site has no scout that is ready and nobody else may ask (F264),
    /// whatever the site's policy says of the file: the operator asked for
    /// one. `None`, and the site keeps the scout it has, when nobody else
    /// may ask.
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

    /// Sends the site's scout for an origin's `robots.txt` and keeps what
    /// it brought back. One request per origin at a time: whoever comes
    /// second waits for the first one's answer.
    fn ask<'a>(&'a self, call: &'a Call, stop: Option<&'a Stop>) -> Asking<'a> {
        Box::pin(self.ask_now(call, stop))
    }

    async fn ask_now(&self, call: &Call, stop: Option<&Stop>) -> Result<Asked, SchedulerError> {
        let lock = self.desk.asking(&call.origin);
        let _held = match stop {
            Some(stop) => {
                let mut stop = stop.clone();
                tokio::select! {
                    held = lock.lock() => held,
                    () = stopped(&mut stop) => return Ok(Asked::Stopped),
                }
            }
            None => lock.lock().await,
        };
        if let Some(known) = self.robots_fresh(&call.origin).await? {
            return Ok(Asked::Known(known));
        }
        // Nobody could ask a moment ago: not again before the minute is
        // over (QA round four's pool0-02: every fetch of the origin sent
        // the scout again, and each refusal named a later moment).
        let plain = call.need.level == Level::Plain;
        if self
            .desk
            .unanswered(&call.origin, plain, self.now())
            .is_some()
        {
            return Ok(Asked::NoAnswer);
        }
        // A plain client from the host's connection, or from a plain exit
        // of the pool's own, needs nobody; any other asks through the
        // site's scout: its browser, or its proxy as the site's plain exit.
        let scout = if self.needs_scout(&call.site, call.need.level).await? {
            let Some(scout) = self
                .choose_scout(
                    &call.site,
                    &call.host,
                    (&call.need.readers, call.need.readers_needed),
                    plain,
                )
                .await?
            else {
                metrics::robots("no_scout");
                return Ok(Asked::NoScout);
            };
            Some(scout)
        } else {
            None
        };

        // A file that makes Kage panic would do so for each page of the origin:
        // it cannot be had, as one the site answers a 503 for (F456).
        let asked = match caught(self.bring(call, scout, stop)).await {
            Err(error) => {
                tracing::error!(origin = call.origin, %error, "a robots.txt could not be read: it counts as unreachable");
                let known = self.keep_file(call, &Answer::Unreachable, None).await?;
                return Ok(Asked::Known(known));
            }
            Ok(asked) => asked?,
        };
        // The scout's request of a caller that hung up ended with the
        // caller's (F128): the file was not had, and the caller stopped.
        if stop.is_some_and(|stop| *stop.borrow()) && !matches!(asked, Asked::Known(_)) {
            return Ok(Asked::Stopped);
        }
        // A scout that is not ready (its proxy in backoff) is told
        // `no_persona` with a moment to ask again (F107); for the file it
        // is a scout nobody knows the return of, as it was before: the
        // site's file cannot be had now.
        if let (
            Asked::Refused(Refused {
                reason: Refusal::NoPersona,
                ..
            }),
            Some(scout),
        ) = (&asked, scout)
            && !self
                .backend()
                .personas()
                .await?
                .iter()
                .any(|view| view.id == scout && view.ready)
        {
            return Ok(Asked::Refused(Refused {
                reason: Refusal::NoPersona,
                retry_at: None,
            }));
        }
        if matches!(asked, Asked::NoAnswer)
            && let Some(retry_at) = self.later(NOT_ASKED_WAIT)
        {
            self.desk
                .note_unanswered(&call.origin, plain, self.now(), retry_at);
        }
        Ok(asked)
    }

    /// Asks for an origin's file, and keeps what the site said.
    async fn bring(
        &self,
        call: &Call,
        scout: Option<PersonaId>,
        stop: Option<&Stop>,
    ) -> Result<Asked, SchedulerError> {
        let mut ran = self.send_scout(call, scout, false, stop).await?;
        // A `304` with nothing kept that it could be about: the file is
        // asked for once more, past the caches on the way (F90). What comes
        // of that is the answer, another `304` too.
        if call.need.level == Level::Plain
            && let Ran::Finished(report) = &ran
            && not_modified(report)
            && self.kept_answer(call).await?.is_none()
        {
            tracing::info!(
                origin = call.origin,
                "a robots.txt was answered 304 and none is kept: it is asked for once more"
            );
            ran = self.send_scout(call, scout, true, stop).await?;
        }
        Ok(match ran {
            Ran::Stopped => Asked::Stopped,
            Ran::Deferred(deferred) => Asked::Refused(Refused {
                reason: deferred.reason,
                retry_at: deferred.retry_at,
            }),
            Ran::Finished(report) => self.keep_answer(call, scout, &report).await?,
        })
    }

    /// One request of the scout's for an origin's file. `past_caches` asks
    /// every cache on the way for the file itself, as a client does that
    /// wants no kept copy of it (RFC 9111 §5.2.1.4); a plain client's only.
    async fn send_scout(
        &self,
        call: &Call,
        scout: Option<PersonaId>,
        past_caches: bool,
        stop: Option<&Stop>,
    ) -> Result<Ran, SchedulerError> {
        let mut order = FetchOrder::get(call.file.clone(), call.need.priority);
        if call.need.level == Level::Plain {
            order.level = Level::Plain;
            if past_caches {
                order.headers = ["Cache-Control", "Pragma"]
                    .map(|name| (name.to_owned(), "no-cache".to_owned()))
                    .to_vec();
            }
        } else {
            // As a person who typed the address: in the scout's browser,
            // once.
            order.level = Level::Human;
            order.arrival = Some(Arrival::Typed);
            order.pin = scout;
        }
        // The file as the server sent it, beside what the browser made
        // of it.
        order.capture.raw = true;
        order.max_retries = Some(0);
        order.max_body_bytes = Some(self.robots.max_bytes);
        order.scout = true;
        order.patience = call.need.patience;
        order.spec = serde_json::json!({ "url": call.file.as_str(), "robots": true });
        let mut scouting = self
            .begin(RequestId::new(), order, call.give_up_at, None)
            .await?;
        scouting.job = call.job;
        scouting.overflowed.clone_from(&call.overflowed);
        Box::pin(self.run(scouting, stop.cloned())).await
    }

    /// What is kept of an origin's file that a `304` can be about: a file
    /// or "there is none", expired or not, and not "unreachable".
    async fn kept_answer(&self, call: &Call) -> Result<Option<RobotsCacheEntry>, SchedulerError> {
        let kept = self.backend().robots(&call.origin).await?;
        Ok(kept.filter(|kept| !kept.unreachable))
    }

    /// When an origin's file may be asked for again after nobody could
    /// ask for it: the moment noted then, so that every refusal
    /// meanwhile names the same one.
    fn unanswered_until(&self, call: &Call) -> Option<DateTime<Utc>> {
        let plain = call.need.level == Level::Plain;
        self.desk
            .unanswered(&call.origin, plain, self.now())
            .or_else(|| self.later(NOT_ASKED_WAIT))
    }

    /// Keeps what the scout's request for an origin's file came to, when
    /// the site had a say in it.
    async fn keep_answer(
        &self,
        call: &Call,
        scout: Option<PersonaId>,
        report: &FetchReport,
    ) -> Result<Asked, SchedulerError> {
        let last = report.last.as_ref();
        if report.attempts.is_empty() {
            // Nobody asked: the scheduler said why.
            let refusal = report
                .reason
                .as_deref()
                .and_then(|reason| reason.parse::<Refusal>().ok());
            return Ok(match refusal {
                Some(reason) => Asked::Refused(Refused {
                    reason,
                    retry_at: report.retry_at,
                }),
                None => Asked::NoAnswer,
            });
        }
        if last.is_none_or(|last| last.courtesy == Courtesy::NotTheSite) {
            // The proxy, the sidecar: the site was not asked, and nothing
            // is known of it.
            metrics::robots("not_asked");
            return Ok(Asked::NoAnswer);
        }
        let mut status = last.and_then(|last| last.status);
        // The file as the site sent it: the body a browser's page carries,
        // else the body the plain client of level 0 read (F99: that one was
        // dropped, and the file was kept empty for a day).
        let body = last.and_then(AttemptOutput::sent_body);
        let mut answer = Answer::of(
            report.outcome,
            status,
            body.as_deref(),
            self.robots.max_bytes,
        );
        // A `304` says the file is what it was (F90, F209): what is kept of
        // it, a file or "there is none", stands for another `ttl`, instead
        // of the site's file being "unreachable" for `error_ttl`. With
        // nothing kept, or only "unreachable", a 304 tells nothing and is
        // no answer, and nothing was revalidated.
        let mut revalidated = false;
        if not_modified(report)
            && let Some(kept) = self.kept_answer(call).await?
        {
            answer = kept.body.map_or(Answer::Missing, Answer::File);
            status = kept.status;
            revalidated = true;
        }
        let known = self.keep_file(call, &answer, status).await?;
        tracing::info!(
            origin = call.origin,
            persona = scout.as_ref().map(tracing::field::display),
            level = call.need.level.label(),
            status,
            revalidated,
            outcome = report.outcome.as_str(),
            unreachable = matches!(known.standing, Standing::Unreachable),
            expires_at = %known.expires_at,
            "a robots.txt was asked for"
        );
        Ok(Asked::Known(known))
    }

    /// Keeps what is known of an origin's file from now on.
    async fn keep_file(
        &self,
        call: &Call,
        answer: &Answer,
        status: Option<u16>,
    ) -> Result<Arc<Known>, SchedulerError> {
        let now = self.now();
        let entry = robots::entry_of(&call.origin, &call.site, answer, status, now, &self.robots);
        // Read before it is stored: one that cannot be is not to be read again
        // from there (F456).
        let known = Arc::new(Known::of(&entry));
        self.backend().save_robots(&entry).await?;
        metrics::robots(match answer {
            Answer::File(_) => "file",
            Answer::Missing => "missing",
            Answer::Unreachable => "unreachable",
        });
        Ok(self.desk.keep(&call.origin, known, now))
    }

    /// The call for the file of the origin of `url`.
    fn call(url: &Url, need: ScoutNeed) -> Option<Call> {
        let host = url.host_str()?.to_ascii_lowercase();
        Some(Call {
            origin: robots::origin_of(url)?,
            site: kage_crawl::site::of_host(&host),
            host,
            file: robots::file_of(url)?,
            need,
            give_up_at: None,
            job: false,
            overflowed: None,
        })
    }

    /// Sends the scout for an origin's file though no fetch waits for it,
    /// so that the next fetch of the origin has a verdict to report. It is
    /// sent once the fetch that found the file unknown has ended, and
    /// whoever made that fetch's attempts (`readers`) is not chosen.
    pub(super) fn follow_up(&self, mut call: Call, readers: impl IntoIterator<Item = PersonaId>) {
        call.need.readers.extend(readers);
        if !self.desk.follow(&call.origin) {
            return;
        }
        let pipeline = self.clone();
        tokio::spawn(async move {
            // However it ends, the next follow-up is let through (F456).
            let asked = caught(pipeline.ask(&call, None))
                .await
                .and_then(|asked| asked);
            let brought = matches!(asked, Ok(Asked::Known(_)));
            if let Err(error) = &asked {
                tracing::warn!(origin = call.origin, %error, "a robots.txt could not be asked for");
            }
            if !brought {
                // Nobody could ask: the next fetches of the origin do not
                // each try again.
                tokio::time::sleep(NOT_ASKED_WAIT).await;
            }
            pipeline.desk.followed(&call.origin);
        });
    }

    /// What `robots.txt` means for the fetch (spec §14). Sets the verdict
    /// its result reports and, where the file is enforced, the gap its
    /// `Crawl-delay` asks for. A flow meets the file of every address its
    /// `goto` steps go to, each under its own site's policy, as a fetch of
    /// that address would (F101): the first that is disallowed ends the
    /// flow `robots_denied` with that address's verdict, before anything is
    /// asked of any site.
    pub(super) async fn robots_gate(
        &self,
        course: &mut Course,
        stop: Option<&Stop>,
    ) -> Result<Gate, SchedulerError> {
        let gate = self.robots_gate_at(course, Whose::Own, stop).await?;
        if !matches!(gate, Gate::Open) {
            return Ok(gate);
        }
        for url in super::flow_gotos(&course.order).into_iter().skip(1) {
            let gate = self.robots_gate_at(course, Whose::Goto(&url), stop).await?;
            if !matches!(gate, Gate::Open) {
                return Ok(gate);
            }
        }
        Ok(Gate::Open)
    }

    /// The gate of one address: the request's own, a later `goto` of a flow
    /// or one a redirect led to, each judged under its own site's policy.
    /// Only the request's own address sets what the result reports, unless
    /// another one is disallowed: then its verdict is the result's, and says
    /// which address it is about.
    #[allow(clippy::too_many_lines)] // One address against its site's file, every way it can be had.
    pub(super) async fn robots_gate_at(
        &self,
        course: &mut Course,
        whose: Whose<'_>,
        stop: Option<&Stop>,
    ) -> Result<Gate, SchedulerError> {
        // The scout's own request is for what the file cannot speak of.
        if course.order.scout {
            return Ok(Gate::Open);
        }
        let (url, robots_policy) = match whose {
            Whose::Own => {
                course.robots = Some(robots::unasked());
                (course.order.url.clone(), course.policy.robots)
            }
            Whose::Goto(url) | Whose::Hop(url) => (url.clone(), self.robots_policy_of(course, url)),
        };
        let mode = match robots::mode(robots_policy, course.order.robots) {
            Ok(mode) => mode,
            Err(conflict) => return Ok(Gate::Denied(Some(conflict.as_str()))),
        };
        if mode == RobotsMode::Ignore {
            return Ok(Gate::Open);
        }
        let order = &course.order;
        let mut readers: Vec<PersonaId> = order.pin.into_iter().collect();
        if matches!(whose, Whose::Hop(_)) {
            // Whoever was led there has read the site, or is to.
            let attempts = course.attempts.iter();
            readers.extend(attempts.filter_map(|attempt| attempt.persona_id));
        }
        let mut readers_needed = 1;
        if let Some(visitors) = &order.visitors {
            readers.extend_from_slice(&visitors.known);
            readers_needed = usize::try_from(visitors.max.max(1)).unwrap_or(1);
        }
        let need = ScoutNeed {
            readers,
            readers_needed,
            priority: order.priority,
            patience: order.patience,
            level: order.level,
        };
        let Some(mut call) = Self::call(&url, need) else {
            return Ok(Gate::Open);
        };
        let known = self.robots_fresh(&call.origin).await?;

        // Where redirects lead is the page's choice: only so many files are
        // asked for because of it.
        if known.is_none()
            && let Whose::Hop(hop) = whose
            && robots::origin_of(&course.order.url).as_ref() != Some(&call.origin)
            && !course.hop_files.may_ask(&call.origin)
        {
            if mode == RobotsMode::Enforce {
                // The request ends here, a job's too: were it to wait, it
                // would ask for as many again each time it is taken up.
                course.robots = Some(whose.says(robots::unreachable()));
                return Ok(Gate::Denied(Some(ROBOTS_UNAVAILABLE)));
            }
            // The result names the first address nobody asked about, unless
            // it has another to name.
            let before = course.robots.as_ref();
            if before.is_none_or(|told| told.allowed && told.url.is_none()) {
                course.robots = Some(robots::unasked().about(hop));
            }
            return Ok(Gate::Open);
        }

        if mode == RobotsMode::Report {
            // Nothing waits: the verdict is what is known, and the scout
            // follows after this fetch for the next one. A later address of
            // a flow reports nothing of its own.
            if matches!(whose, Whose::Goto(_)) {
                return Ok(Gate::Open);
            }
            if let Some(known) = known {
                let verdict = known
                    .verdict(&self.robots.agents, &url)
                    .unwrap_or_else(robots::unreachable);
                // The first address of the way that the file disallows is
                // what the result reports; the request's own when none is.
                let before = course.robots.as_ref();
                let reports = match whose {
                    Whose::Own | Whose::Goto(_) => true,
                    Whose::Hop(_) => !verdict.allowed && before.is_none_or(|told| told.allowed),
                };
                if reports {
                    course.robots = Some(whose.says(verdict));
                }
            } else {
                call.need.priority = Priority::Job;
                call.need.patience = Some(FOLLOW_UP_PATIENCE);
                course.robots_due.push(call);
            }
            return Ok(Gate::Open);
        }

        // Enforced: nothing of the origin is fetched without a verdict.
        let known = if let Some(known) = known {
            known
        } else {
            // Its caller would wait in vain for whoever reads the page: no
            // scout asks for the file first (F285).
            if let Some(first) = self.scheduler.out_past_wall(&self.work(course)).await? {
                return Ok(Gate::Refused(Refused {
                    reason: Refusal::NoPersona,
                    retry_at: Some(first),
                }));
            }
            call.give_up_at = course.give_up_at;
            call.job = course.job;
            call.overflowed.clone_from(&course.overflowed);
            match self.ask(&call, stop).await? {
                Asked::Known(known) => known,
                Asked::NoScout => {
                    let retry_at = self.later(self.robots.error_ttl);
                    return Ok(unavailable(course, whose, ROBOTS_NO_SCOUT, retry_at));
                }
                // The scout is not ready and nobody knows until when: the
                // verdict cannot be had now.
                Asked::Refused(Refused {
                    reason: Refusal::NoPersona,
                    retry_at: None,
                })
                | Asked::NoAnswer => {
                    let retry_at = self.unanswered_until(&call);
                    return Ok(unavailable(course, whose, ROBOTS_UNAVAILABLE, retry_at));
                }
                Asked::Refused(refused) => return Ok(Gate::Refused(refused)),
                Asked::Stopped => return Ok(Gate::Stopped),
            }
        };
        let Some(verdict) = known.verdict(&self.robots.agents, &url) else {
            // Unreachable means disallowed (RFC 9309 §2.3.1.4) until the
            // file is asked for again, and the result says so.
            return Ok(unavailable(
                course,
                whose,
                ROBOTS_UNAVAILABLE,
                Some(known.expires_at),
            ));
        };
        let allowed = verdict.allowed;
        let floor = robots::gap_floor(&verdict);
        match whose {
            Whose::Own => {
                course.gap_floor = floor;
                course.robots = Some(verdict);
            }
            Whose::Goto(url) | Whose::Hop(url) => {
                // The `Crawl-delay` of a later site paces the flow's persona
                // there; a disallowed address is what the result reports.
                let host = url
                    .host_str()
                    .map(str::to_ascii_lowercase)
                    .unwrap_or_default();
                if let Some(leg) = course.legs.iter_mut().find(|leg| leg.domain == host) {
                    leg.gap_floor = leg.gap_floor.max(floor);
                } else if host == course.domain {
                    course.gap_floor = course.gap_floor.max(floor);
                }
                if !allowed {
                    course.robots = Some(whose.says(verdict));
                }
            }
        }
        Ok(if allowed {
            Gate::Open
        } else {
            Gate::Denied(None)
        })
    }

    /// The `robots` mode of the policy an address of a request is judged
    /// under: the policy of the site it belongs to as the request holds it
    /// since it began (a later site of a flow, F101, or its own domain),
    /// so that the robots check and the rest of the request read one
    /// policy (F163); the policy in force for a site the request does not
    /// know.
    pub(super) fn robots_policy_of(&self, course: &Course, url: &Url) -> RobotsMode {
        let host = host_of(url);
        if host == course.domain {
            return course.policy.robots;
        }
        course
            .legs
            .iter()
            .find(|leg| leg.domain == host)
            .map_or_else(|| self.robots_mode_in_force(&host), |leg| leg.policy.robots)
    }

    /// The `robots` mode of the policy in force for a host.
    pub(super) fn robots_mode_in_force(&self, host: &str) -> RobotsMode {
        let policies = self.verdicts.policies().current();
        policies.domains.resolve(host).robots
    }

    /// What a flow's result reports of `robots.txt` when the flow ended on
    /// another address than its own (F186): the verdict of the address it
    /// ended on, as a fetch of that address would report it, under the
    /// policy of its site. What is known of that site's file is read;
    /// nothing is asked of anybody. A file nothing is known of yet is
    /// reported as not fetched; one kept as unreachable as not fetched
    /// and not allowed, as a fetch of the address would report it
    /// (level0-04).
    pub(super) async fn robots_at_end(
        &self,
        course: &Course,
        ended: &Url,
    ) -> Result<RobotsVerdict, SchedulerError> {
        let policy = self.robots_policy_of(course, ended);
        if !matches!(
            robots::mode(policy, course.order.robots),
            Ok(RobotsMode::Enforce | RobotsMode::Report)
        ) {
            return Ok(robots::unasked().about(ended));
        }
        let Some(origin) = robots::origin_of(ended) else {
            return Ok(robots::unasked().about(ended));
        };
        let verdict = match self.robots_fresh(&origin).await? {
            Some(known) => known
                .verdict(&self.robots.agents, ended)
                .unwrap_or_else(robots::unreachable),
            None => robots::unasked(),
        };
        Ok(verdict.about(ended))
    }

    /// What a crawl is told about an address before it makes it a page of
    /// its own: whether the site's enforced file is known to disallow it.
    /// Nothing is asked of anybody; an address nothing is known of yet is
    /// [`Peek::Go`], and its fetch waits for the verdict.
    ///
    /// # Errors
    ///
    /// Fails when the backend fails.
    pub async fn robots_peek(&self, url: &Url, wish: RobotsWish) -> Result<Peek, SchedulerError> {
        let Some(host) = url.host_str().map(str::to_ascii_lowercase) else {
            return Ok(Peek::Go);
        };
        let policy = self.verdicts.policies().current().domains.resolve(&host);
        if robots::mode(policy.robots, wish) != Ok(RobotsMode::Enforce) {
            return Ok(Peek::Go);
        }
        let Some(origin) = robots::origin_of(url) else {
            return Ok(Peek::Go);
        };
        let verdict = self
            .robots_fresh(&origin)
            .await?
            .and_then(|known| known.verdict(&self.robots.agents, url));
        Ok(match verdict {
            Some(verdict) if !verdict.allowed => Peek::Denied(verdict),
            _ => Peek::Go,
        })
    }

    /// Whether what the site's file says of `url` is known, or nothing has
    /// to know it: true where the file is not enforced, or where a fresh
    /// reading of the origin's file is kept. Nothing is asked of anybody.
    /// A crawl reads an origin's file before it asks for a sitemap there
    /// (crawl-03: [`Pipeline::robots_peek`] says go for an origin nothing
    /// is known of, and a sitemap waits for no verdict).
    ///
    /// # Errors
    ///
    /// Fails when the backend fails.
    pub async fn robots_settled(
        &self,
        url: &Url,
        wish: RobotsWish,
    ) -> Result<bool, SchedulerError> {
        let Some(host) = url.host_str().map(str::to_ascii_lowercase) else {
            return Ok(true);
        };
        let policy = self.verdicts.policies().current().domains.resolve(&host);
        if robots::mode(policy.robots, wish) != Ok(RobotsMode::Enforce) {
            return Ok(true);
        }
        let Some(origin) = robots::origin_of(url) else {
            return Ok(true);
        };
        Ok(self.robots_fresh(&origin).await?.is_some())
    }

    /// Reads the `robots.txt` of the origin of `url` for somebody who
    /// waits for it: from what is kept, else by the site's scout.
    ///
    /// # Errors
    ///
    /// Fails when the backend fails.
    pub async fn robots_read(
        &self,
        url: &Url,
        wish: RobotsWish,
        need: ScoutNeed,
        stop: Stop,
    ) -> Result<RobotsRead, SchedulerError> {
        let Some(call) = Self::call(url, need) else {
            return Ok(RobotsRead::NotAsked);
        };
        let policy = self
            .verdicts
            .policies()
            .current()
            .domains
            .resolve(&call.host);
        if matches!(
            robots::mode(policy.robots, wish),
            Ok(RobotsMode::Ignore) | Err(_)
        ) {
            return Ok(RobotsRead::NotAsked);
        }
        let known = match self.robots_fresh(&call.origin).await? {
            Some(known) => known,
            None => match self.ask(&call, Some(&stop)).await? {
                Asked::Known(known) => known,
                Asked::NoScout => return Ok(RobotsRead::NoScout),
                Asked::Refused(refused) => {
                    return Ok(RobotsRead::Later(Deferred {
                        reason: refused.reason,
                        retry_at: refused.retry_at,
                        alone: false,
                    }));
                }
                Asked::NoAnswer => {
                    return Ok(RobotsRead::Later(Deferred {
                        reason: Refusal::RobotsUnavailable,
                        retry_at: self.unanswered_until(&call),
                        alone: false,
                    }));
                }
                Asked::Stopped => return Ok(RobotsRead::Stopped),
            },
        };
        Ok(match &known.standing {
            Standing::Unreachable => RobotsRead::Unreachable {
                until: known.expires_at,
            },
            Standing::Missing => RobotsRead::Read {
                found: false,
                sitemaps: Vec::new(),
            },
            Standing::Rules(_) => RobotsRead::Read {
                found: true,
                sitemaps: known.sitemaps().to_vec(),
            },
        })
    }
}
