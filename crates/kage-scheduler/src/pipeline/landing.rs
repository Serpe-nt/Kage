//! Where a request's redirects lead (F53): to an address a `deny` pattern
//! of its crawl names, or to a site whose scout reads none of its pages
//! (spec §14, D64).
//!
//! When that can be told depends on who follows the redirect:
//!
//! - Kage's own clients (levels 0 and 1) ask [`HopRuler`] before each hop.
//!   A `deny` pattern stops them at the redirect, and so does a site whose
//!   scout makes the attempt (level 1).
//! - A browser follows by itself, and no request of it is intercepted: the
//!   addresses it went through are judged after the fact, and a page reached
//!   over one that may not be read is dropped. A persona the browser took to
//!   a page of a site whose scout it was is that site's scout no more.
//!
//! [`Pipeline::landing`] does both after every attempt, with the attempt's
//! turn given back. An attempt of Kage's own clients that stopped for its
//! scout is made again by another persona. A `POST` is never made again: its
//! caller sends it.
//!
//! A request taken up again judges every address its last stored attempt
//! went through before it asks anything ([`Pipeline::known_landing`]).
//!
//! A flow is not judged here: its steps are its caller's.

use std::sync::Arc;

use async_trait::async_trait;
use kage_core::domain::Attempt;
use kage_core::ids::PersonaId;
use kage_core::outcome::Outcome;
use kage_crawl::scope::DenyRules;
use kage_http::HopRules;
use url::Url;

use super::{Course, Pipeline, Ran, SESSION_PERSONA_CONFLICT};
use crate::SchedulerError;
use crate::executor::{REDIRECT_DENIED, REDIRECT_SCOUT, STORE_UNAVAILABLE};

/// A site a request's redirects led to, or pointed at, and its scout as it
/// was known then: the scout of none of them makes an attempt of the
/// request, which may be led there again (D64).
#[derive(Debug, Clone)]
pub(super) struct HopSite {
    /// The registrable domain.
    pub(super) site: String,
    /// Its scout when the request learned of the site, or since.
    pub(super) scout: Option<PersonaId>,
}

/// What the clients of levels 0 and 1 ask before they follow a redirect.
#[derive(Debug)]
pub(super) struct HopRuler {
    pipeline: Pipeline,
    deny: Option<Arc<DenyRules>>,
    /// The persona that makes the attempt (level 1): it is never led to a
    /// page of a site whose scout it is, or that knows its address as a
    /// plain exit (F74).
    persona: Option<PersonaId>,
}

impl HopRuler {
    /// Whether `persona` reads nothing of the site of `url`.
    async fn reads_nothing(&self, persona: PersonaId, url: &Url) -> Result<bool, SchedulerError> {
        Ok(self.pipeline.scout_at(url).await? == Some(persona)
            || self.pipeline.former_exits_at(url).await?.contains(&persona))
    }
}

#[async_trait]
impl HopRules for HopRuler {
    async fn may_ask(&self, url: &Url) -> Result<(), &'static str> {
        if self.deny.as_ref().is_some_and(|deny| deny.names(url)) {
            return Err(REDIRECT_DENIED);
        }
        let Some(persona) = self.persona else {
            return Ok(());
        };
        match self.reads_nothing(persona, url).await {
            Ok(false) => Ok(()),
            Ok(true) => Err(REDIRECT_SCOUT),
            Err(error) => {
                // Whose scout the persona is cannot be told: it is not led
                // there, and the attempt is made again.
                tracing::warn!(%error, "the scout of a redirect's site could not be read");
                Err(STORE_UNAVAILABLE)
            }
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
/// to be made again: the persona is the scout of the site it pointed at, or
/// the store could not say whether it is.
fn made_again(reason: Option<&str>) -> bool {
    matches!(reason, Some(REDIRECT_SCOUT | STORE_UNAVAILABLE))
}

impl Pipeline {
    /// What the clients of levels 0 and 1 are to ask before they follow a
    /// redirect of this request, made by `persona` (none at level 0). Of the
    /// scout, whose files are no pages, only what `deny` names is asked.
    pub(super) fn hop_rules(
        &self,
        course: &Course,
        persona: Option<PersonaId>,
    ) -> Arc<dyn HopRules> {
        Arc::new(HopRuler {
            pipeline: self.clone(),
            deny: course.order.deny.clone(),
            persona: persona.filter(|_| !course.order.scout && !self.scouts.own_scout),
        })
    }

    /// Judges where the attempt that was just made led, and goes on with
    /// the course when all of it may be read. `Err` with how the run ended
    /// when it ends here: the page is dropped, and the result names the
    /// address that barred it as `final_url`.
    pub(super) async fn landing(
        &self,
        mut course: Course,
    ) -> Result<Result<Course, Ran>, SchedulerError> {
        // What a flow read elsewhere was written down with its attempt.
        if course.order.flow.is_some() {
            return Ok(Ok(course));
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
        // A scout reads no page of the sites its files led to.
        if !course.order.scout {
            self.read_on_the_way(&course, read).await?;
            let silent = way.unanswered.iter();
            let sites: Vec<Url> = chain.iter().chain(silent).cloned().collect();
            self.note_hops(&mut course, &sites).await?;
        }
        if stopped && made_again(reason.as_deref()) {
            // Another persona makes it where this one is a scout: it is one
            // of the course now. A session never moves to another persona,
            // and a `POST` is sent once, by its caller (F53).
            let scouts = reason.as_deref() == Some(REDIRECT_SCOUT);
            let ending = if scouts && course.order.pin.is_some() {
                Some(SESSION_PERSONA_CONFLICT.to_owned())
            } else {
                reason.filter(|_| course.order.method == http::Method::POST)
            };
            let Some(reason) = ending else {
                return Ok(Ok(course));
            };
            let ran = self.ended(course, &reason).await?;
            return Ok(Err(ran));
        }
        let listed = way.steps().into_iter().find(|(_, hop)| course.lists(hop));
        let Some((at, hop)) = listed else {
            return Ok(Ok(course));
        };
        if let Some(last) = course.last.as_mut() {
            last.bar(REDIRECT_DENIED, &chain[..at], hop);
        }
        Ok(Err(self.ended(course, REDIRECT_DENIED).await?))
    }

    /// Ends the run of a request that goes no further for `reason`.
    pub(super) async fn ended(&self, course: Course, reason: &str) -> Result<Ran, SchedulerError> {
        let report = self
            .conclude(
                course,
                Outcome::ProviderError,
                Some(reason.to_owned()),
                None,
            )
            .await?;
        Ok(Ran::Finished(Box::new(report)))
    }

    /// What a request taken up again ends with before it asks anything:
    /// where its attempts were led is judged first, so that nobody goes there
    /// for nothing, and the scouts of those sites make none of its attempts.
    /// `None` when it goes on.
    ///
    /// A `POST` whose last attempt stopped at a redirect, to have been made
    /// again, is not (F53): the process that made it may have gone away
    /// before it judged where it was led.
    pub(super) async fn known_landing(
        &self,
        course: &mut Course,
    ) -> Result<Option<String>, SchedulerError> {
        if course.order.scout || course.order.flow.is_some() || course.last.is_some() {
            return Ok(None);
        }
        let Some(attempt) = course.attempts.last() else {
            return Ok(None);
        };
        // An attempt that did not reach the store before it asked anything
        // names no address.
        if course.order.method == http::Method::POST
            && made_again(attempt.reason.as_deref())
            && attempt.final_url.is_some()
        {
            return Ok(attempt.reason.clone());
        }
        let start = course.order.url.clone();
        let chain = led_through(&start, attempt);
        // An attempt that stopped for its scout says so for good: one after
        // it that was led nowhere does not give the page back to that
        // persona (F289).
        let stopped: Vec<Vec<Url>> = course
            .attempts
            .iter()
            .filter(|attempt| attempt.reason.as_deref() == Some(REDIRECT_SCOUT))
            .map(|attempt| led_through(&start, attempt))
            .collect();
        for chain in stopped.iter().chain([&chain]) {
            self.note_hops(course, chain).await?;
        }
        let listed = chain.iter().skip(1).any(|hop| course.lists(hop));
        Ok(listed.then(|| REDIRECT_DENIED.to_owned()))
    }

    /// Records the sites of a chain besides the request's own: their scouts
    /// make none of its attempts.
    async fn note_hops(&self, course: &mut Course, chain: &[Url]) -> Result<(), SchedulerError> {
        if course.order.scout || self.scouts.own_scout {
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
            let former = self.former_exits(vec![site.clone()]).await?;
            course.former_exits.extend(former);
            course.hops.push(HopSite { site, scout });
        }
        Ok(())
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
