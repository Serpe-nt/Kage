//! Where a request's redirects lead (spec §14, F53): the target of a
//! redirect is an address like the one that was asked for, to the
//! `robots.txt` of its site, as its policy says, and to a crawl's `deny`
//! patterns. Its site's scout reads none of its pages there either (D46).
//!
//! When that can be told depends on who follows the redirect:
//!
//! - Kage's own clients (levels 0 and 1) ask [`HopRuler`] before each hop,
//!   which answers from what is known and asks nobody: the attempt holds its
//!   turn at the site, and the scout's request might wait for that turn. A
//!   file that is enforced and not known stops the client at the redirect,
//!   and so does a site whose scout makes the attempt (level 1).
//! - A browser follows by itself, and no request of it is intercepted: the
//!   addresses it went through are judged after the fact, and a page reached
//!   over one that may not be read is dropped. A persona the browser took to
//!   a page of a site whose scout it was is that site's scout no more.
//!
//! [`Pipeline::landing`] does both after every attempt, with the attempt's
//! turn given back: there the file nobody knew is asked for by the site's
//! scout, as for an address asked for by name, and an attempt of Kage's own
//! clients that stopped for it is made again, by another persona where it
//! stopped for its scout. A `POST` is never made again: its caller sends it.
//!
//! A request taken up again judges every address its last stored attempt
//! went through before it asks anything ([`Pipeline::known_landing`]).
//!
//! A request asks for [`HOP_FILES`] files at most because of where it was
//! led. Of an address past that nothing is found out: under `enforce` the
//! request ends there, under `report` its result says so.
//!
//! A flow is not judged here: the gate reads the file of every address it
//! names, and its result reports the verdict of the address it ended on.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use kage_core::domain::{Attempt, Render};
use kage_core::ids::PersonaId;
use kage_core::outcome::Outcome;
use kage_core::policy::RobotsMode;
use kage_crawl::scope::DenyRules;
use kage_http::HopRules;
use url::Url;

use super::gate::{Gate, ROBOTS_UNAVAILABLE, Whose};
use super::{Course, Pipeline, Ran, SESSION_PERSONA_CONFLICT, Stop};
use crate::SchedulerError;
use crate::executor::{HOP_DISALLOWED, REDIRECT_DENIED, REDIRECT_SCOUT, Step};
use crate::robots::{self, RobotsWish};

/// A site a request's redirects led to, or pointed at, and its scout as it
/// was known then: the scout of none of them makes an attempt of the
/// request, which may be led there again (D46).
#[derive(Debug, Clone)]
pub(super) struct HopSite {
    /// The registrable domain.
    pub(super) site: String,
    /// Its scout when the request learned of the site, or since.
    pub(super) scout: Option<PersonaId>,
}

/// How many `robots.txt` files one request asks for at most because of where
/// its redirects led.
const HOP_FILES: usize = 5;

/// The origins whose file a request asked for because of where its redirects
/// led, over all the attempts of a run; a job's page that is taken up again
/// begins anew. A file that is known already is not asked for, and that of
/// the address asked for is not counted.
#[derive(Debug, Default)]
pub(super) struct HopFiles(Vec<String>);

impl HopFiles {
    /// Whether the file of `origin` may be asked for, which counts it: each
    /// origin once, [`HOP_FILES`] of them.
    pub(super) fn may_ask(&mut self, origin: &str) -> bool {
        if self.0.iter().any(|asked| asked == origin) {
            return true;
        }
        let room = self.0.len() < HOP_FILES;
        if room {
            self.0.push(origin.to_owned());
        }
        room
    }
}

/// What the clients of levels 0 and 1 ask before they follow a redirect.
#[derive(Debug)]
pub(super) struct HopRuler {
    pipeline: Pipeline,
    /// The request's own host and the mode of its policy, held since the
    /// request began (F163).
    own: (String, RobotsMode),
    wish: RobotsWish,
    deny: Option<Arc<DenyRules>>,
    /// The persona that makes the attempt (level 1): it is never led to a
    /// page of a site whose scout it is.
    persona: Option<PersonaId>,
}

#[async_trait]
impl HopRules for HopRuler {
    async fn may_ask(&self, url: &Url) -> Result<(), &'static str> {
        if self.deny.as_ref().is_some_and(|deny| deny.names(url)) {
            return Err(REDIRECT_DENIED);
        }
        // Whatever the site's policy says of its file: its scout's proxy
        // may be the address its level 0 leaves by (spec §25).
        if let Some(persona) = self.persona {
            match self.pipeline.scout_at(url).await {
                Ok(scout) if scout == Some(persona) => return Err(REDIRECT_SCOUT),
                Ok(_) => {}
                Err(error) => {
                    // Whose scout the persona is cannot be told: it is not
                    // led there, and the pipeline looks again.
                    tracing::warn!(%error, "the scout of a redirect's site could not be read");
                    return Err(ROBOTS_UNAVAILABLE);
                }
            }
        }
        let host = host_of(url);
        let policy = if host == self.own.0 {
            self.own.1
        } else {
            self.pipeline.robots_mode_in_force(&host)
        };
        match robots::mode(policy, self.wish) {
            Err(conflict) => return Err(conflict.as_str()),
            Ok(RobotsMode::Ignore | RobotsMode::Report) => return Ok(()),
            Ok(RobotsMode::Enforce) => {}
        }
        let Some(origin) = robots::origin_of(url) else {
            return Ok(());
        };
        let known = match self.pipeline.robots_fresh(&origin).await {
            Ok(known) => known,
            Err(error) => {
                // As if nothing were known: the gate after the attempt reads
                // it again and says what is wrong with the store.
                tracing::warn!(%origin, %error, "what is kept of a robots.txt could not be read");
                None
            }
        };
        match known.and_then(|known| known.verdict(&self.pipeline.robots.agents, url)) {
            Some(verdict) if verdict.allowed => Ok(()),
            Some(_) => Err(HOP_DISALLOWED),
            None => Err(ROBOTS_UNAVAILABLE),
        }
    }
}

/// The host of an address as policies are keyed by it.
pub(super) fn host_of(url: &Url) -> String {
    url.host_str()
        .map(|host| host.trim_end_matches('.').to_ascii_lowercase())
        .unwrap_or_default()
}

/// Whether an attempt that ended with `reason` stopped at a redirect only
/// to be made again: the file of where it pointed was not known, or the
/// persona was the scout of that site.
fn made_again(reason: Option<&str>) -> bool {
    matches!(reason, Some(ROBOTS_UNAVAILABLE | REDIRECT_SCOUT))
}

impl Pipeline {
    /// What the clients of levels 0 and 1 are to ask before they follow a
    /// redirect of this request, made by `persona` (none at level 0).
    /// `None` for the scout, whose files speak of themselves.
    pub(super) fn hop_rules(
        &self,
        course: &Course,
        persona: Option<PersonaId>,
    ) -> Option<Arc<dyn HopRules>> {
        if course.order.scout {
            return None;
        }
        Some(Arc::new(HopRuler {
            pipeline: self.clone(),
            own: (course.domain.clone(), course.policy.robots),
            wish: course.order.robots,
            deny: course.order.deny.clone(),
            persona: persona.filter(|_| !self.robots.own_scout),
        }))
    }

    /// Judges where the attempt that was just made led, and goes on with
    /// the course when all of it may be read. `Err` with how the run ended
    /// when it ends here: the page is dropped, and the result names the
    /// address that barred it as `final_url`.
    pub(super) async fn landing(
        &self,
        mut course: Course,
        stop: Option<&Stop>,
    ) -> Result<Result<Course, Ran>, SchedulerError> {
        if course.order.scout || course.order.flow.is_some() {
            return Ok(Ok(course));
        }
        // An attempt before this one may have been led elsewhere.
        match &course.robots_asked {
            Some(asked) => course.robots = Some(asked.clone()),
            None => course.robots_asked = course.robots.clone(),
        }
        let Some(last) = course.last.as_ref().filter(|last| {
            // Of either nothing was kept.
            last.outcome() != Outcome::SsrfDenied
                && last.reason.as_deref() != Some("too_many_redirects")
        }) else {
            return Ok(Ok(course));
        };
        let way = last.way(&course.order.url);
        let chain = &way.chain;
        // A client that stopped at a redirect asked nothing of where it
        // pointed.
        let stopped = last.stopped_at_hop();
        let reason = last.reason.clone();
        let read = if stopped {
            &chain[..chain.len().saturating_sub(1)]
        } else {
            &chain[..]
        };
        self.read_on_the_way(&course, read).await?;
        let silent = way.unanswered.iter();
        let sites: Vec<Url> = chain.iter().chain(silent).cloned().collect();
        self.note_hops(&mut course, &sites).await?;
        // Sent once, by its caller: Kage does not send it again (F53).
        let posted =
            stopped && made_again(reason.as_deref()) && course.order.method == http::Method::POST;
        if stopped && reason.as_deref() == Some(REDIRECT_SCOUT) {
            // The persona is the scout of the site it was led to, which it
            // reads nothing of. A session never moves to another persona.
            let ending = if course.order.pin.is_some() {
                Some(SESSION_PERSONA_CONFLICT)
            } else {
                posted.then_some(REDIRECT_SCOUT)
            };
            if let Some(reason) = ending {
                let report = self
                    .conclude(
                        course,
                        Outcome::ProviderError,
                        Some(reason.to_owned()),
                        None,
                    )
                    .await?;
                return Ok(Err(Ran::Finished(Box::new(report))));
            }
            // Another persona makes it: this one is a scout of the course.
            return Ok(Ok(course));
        }
        for (at, step) in way.steps() {
            let (hop, judged) = match step {
                Step::Hop(hop) => (hop, self.hop_gate(&mut course, hop, stop).await?),
                Step::OwnTry(hop) if course.lists(hop) => (hop, Gate::Listed),
                Step::OwnTry(_) => continue,
                Step::Unanswered(hop) => (hop, self.silent_gate(&mut course, hop, stop).await?),
            };
            let gate = match judged {
                Gate::Open => continue,
                // Nobody waits for the page any more, or nobody sends it
                // again, and whether it may be read was not found out: it is
                // not handed on.
                Gate::Stopped if posted || !course.waits_like_a_job() => Gate::Unavailable {
                    reason: ROBOTS_UNAVAILABLE,
                    retry_at: None,
                },
                gate => gate,
            };
            course.bar(&chain[..at], hop, &gate);
            let may_wait = course.progress.attempts_left() && !posted;
            return Ok(Err(Box::pin(self.barred(course, gate, may_wait)).await?));
        }
        if posted {
            // Where it was led may be asked for from now on: by its caller.
            let gate = Gate::Unavailable {
                reason: ROBOTS_UNAVAILABLE,
                retry_at: Some(self.now()),
            };
            return Ok(Err(Box::pin(self.barred(course, gate, false)).await?));
        }
        Ok(Ok(course))
    }

    /// How a `POST` taken up again ends whose last attempt stopped at a
    /// redirect, to have been made again: it is not (F53). The process that
    /// made it may have gone away before it judged where it was led. `None`
    /// for any other request.
    pub(super) async fn sent_once(
        &self,
        course: &Course,
    ) -> Result<Option<(Outcome, &'static str, Option<DateTime<Utc>>)>, SchedulerError> {
        if course.order.method != http::Method::POST || course.last.is_some() {
            return Ok(None);
        }
        let Some(attempt) = course.attempts.last() else {
            return Ok(None);
        };
        let reason = match attempt.reason.as_deref() {
            Some(ROBOTS_UNAVAILABLE) => ROBOTS_UNAVAILABLE,
            Some(REDIRECT_SCOUT) => {
                return Ok(Some((Outcome::ProviderError, REDIRECT_SCOUT, None)));
            }
            _ => return Ok(None),
        };
        let origin = attempt
            .final_url
            .as_deref()
            .and_then(|url| Url::parse(url).ok())
            .and_then(|url| robots::origin_of(&url));
        let retry_at = match origin {
            Some(origin) if self.robots_fresh(&origin).await?.is_some() => Some(self.now()),
            _ => None,
        };
        Ok(Some((Outcome::RobotsDenied, reason, retry_at)))
    }

    /// The gate of a request taken up again whose last attempt was led
    /// somewhere: every address it went through is judged before the site
    /// is asked again, so that nobody goes there for nothing, and the
    /// scouts of their sites make none of its attempts.
    pub(super) async fn known_landing(
        &self,
        course: &mut Course,
        stop: Option<&Stop>,
    ) -> Result<Gate, SchedulerError> {
        if course.order.scout || course.order.flow.is_some() || course.last.is_some() {
            return Ok(Gate::Open);
        }
        let Some(attempt) = course.attempts.last() else {
            return Ok(Gate::Open);
        };
        let start = course.order.url.clone();
        let chain = led_through(&start, attempt);
        // A browser that failed with no status read nothing where it ended.
        let unread = attempt.render == Render::Browser
            && attempt.status.is_none()
            && !attempt.outcome.is_success();
        let silent = attempt.final_url.as_deref().filter(|_| unread);
        let silent = silent.and_then(|url| Url::parse(url).ok());
        // An attempt that stopped for its scout says so for good: one after
        // it that was led nowhere does not give the page back to that
        // persona (F289).
        let stopped: Vec<Vec<Url>> = course
            .attempts
            .iter()
            .filter(|attempt| attempt.reason.as_deref() == Some(REDIRECT_SCOUT))
            .map(|attempt| led_through(&start, attempt))
            .collect();
        for chain in &stopped {
            self.note_hops(course, chain).await?;
        }
        self.note_hops(course, &chain).await?;
        let asked = course.robots.clone();
        for hop in chain.iter().skip(1) {
            let gate = if silent.as_ref() == Some(hop) {
                self.silent_gate(course, hop, stop).await?
            } else {
                self.hop_gate(course, hop, stop).await?
            };
            if !matches!(gate, Gate::Open) {
                return Ok(gate);
            }
        }
        // Where the next attempt is led is for it to say.
        course.robots = asked;
        Ok(Gate::Open)
    }

    /// Records the sites of a chain besides the request's own: their scouts
    /// make none of its attempts.
    async fn note_hops(&self, course: &mut Course, chain: &[Url]) -> Result<(), SchedulerError> {
        if course.order.scout || self.robots.own_scout {
            return Ok(());
        }
        for hop in chain.iter().skip(1) {
            let site = kage_crawl::site::of_host(&host_of(hop));
            let known = site == course.site
                || course.legs.iter().any(|leg| leg.site == site)
                || course.hops.iter().any(|known| known.site == site);
            if site.is_empty() || known {
                continue;
            }
            let scout = self.site_scout(&site).await?;
            course.hops.push(HopSite { site, scout });
        }
        Ok(())
    }

    /// What the persona of the last attempt read of other hosts on its way
    /// to the page, `read` being the addresses it went through: a page of
    /// each, which keeps it from scouting their sites for
    /// `robots.scout_quarantine` (D46). Where it was a site's scout, the
    /// site has none from now on and gets another when one is needed: a
    /// browser follows a redirect before anybody can tell where it leads.
    async fn read_on_the_way(&self, course: &Course, read: &[Url]) -> Result<(), SchedulerError> {
        let Some(persona) = course.last_persona.as_ref().map(|persona| persona.id) else {
            return Ok(());
        };
        let mut hosts: Vec<String> = Vec::new();
        for url in read.iter().skip(1) {
            // Its own site counted the page when the attempt was dispatched.
            let host = host_of(url);
            let elsewhere = kage_crawl::site::of_host(&host) != course.site;
            if !host.is_empty() && elsewhere && !hosts.contains(&host) {
                hosts.push(host);
            }
        }
        let now = self.now();
        for host in hosts {
            self.backend().dispatched(persona, &host, None, now).await?;
            if course.order.scout || self.robots.own_scout {
                continue;
            }
            let site = kage_crawl::site::of_host(&host);
            if self.drop_scout(&site, persona).await? {
                tracing::warn!(
                    %site,
                    %persona,
                    "a redirect led a site's scout to one of its pages: it is the site's scout no more"
                );
            }
        }
        Ok(())
    }

    /// Takes `persona` off as the scout of `site`, when it is. Held with the
    /// choice of the site's scout, so that no choice made at the same time
    /// is undone.
    async fn drop_scout(&self, site: &str, persona: PersonaId) -> Result<bool, SchedulerError> {
        let _one = self.desk.choosing(site).lock_owned().await;
        if self.backend().scout(site).await? != Some(persona) {
            return Ok(false);
        }
        self.backend().clear_scout(site, persona).await?;
        self.desk.note_scout(site, None);
        Ok(true)
    }

    /// The gate of one address a redirect led to: the crawl's `deny`
    /// patterns, then the `robots.txt` of its site under its site's policy.
    async fn hop_gate(
        &self,
        course: &mut Course,
        hop: &Url,
        stop: Option<&Stop>,
    ) -> Result<Gate, SchedulerError> {
        if course.lists(hop) {
            return Ok(Gate::Listed);
        }
        self.robots_gate_at(course, Whose::Hop(hop), stop).await
    }

    /// The gate of an address a page's tab was sent to and that never
    /// answered: nothing of it was read, so that only what is known already
    /// speaks of it, the crawl's `deny` and a `robots.txt` that is held. A
    /// file nobody has, or one that could not be had, says nothing, and
    /// neither does a policy that conflicts with the request's `robots`.
    async fn silent_gate(
        &self,
        course: &mut Course,
        url: &Url,
        stop: Option<&Stop>,
    ) -> Result<Gate, SchedulerError> {
        if course.lists(url) {
            return Ok(Gate::Listed);
        }
        let mode = robots::mode(self.robots_policy_of(course, url), course.order.robots);
        let Some(origin) = robots::origin_of(url).filter(|_| mode.is_ok()) else {
            return Ok(Gate::Open);
        };
        let held = self.robots_fresh(&origin).await?;
        let verdict = held.and_then(|known| known.verdict(&self.robots.agents, url));
        if verdict.is_none_or(|verdict| verdict.allowed) {
            return Ok(Gate::Open);
        }
        self.robots_gate_at(course, Whose::Hop(url), stop).await
    }
}

/// The addresses `attempt` of a page went through, `start` first: what was
/// asked for, each redirect and where it ended.
fn led_through(start: &Url, attempt: &Attempt) -> Vec<Url> {
    std::iter::once(start.clone())
        .chain(
            attempt
                .redirects
                .iter()
                .chain(&attempt.final_url)
                .filter_map(|url| Url::parse(url).ok())
                .filter(|url| url != start),
        )
        .collect()
}
