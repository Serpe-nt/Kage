//! What a persona read of sites that are not its request's (spec §14, D46):
//! a browser follows a redirect, and a flow's click, before anybody can
//! tell where it leads. The page is counted where it was read, which keeps
//! the persona from scouting that site for `robots.scout_quarantine`, and
//! where the persona was the site's scout it is so no more: the site gets
//! another when one is needed.
//!
//! An attempt is stored before this is written down. A server that goes
//! away in between leaves it to whoever takes the request up again, from
//! what is stored of the attempt, and a page is counted once
//! ([`Pipeline::read_before`]). Of a flow it is written down before its
//! persona is given back, also when the attempt could not be stored yet and
//! is tried again: until it is, only this says what the persona read (F398).
//! What was stored of a flow is the way of the
//! page it ended on, so that what a step before that one read is not known
//! any more; and a request nobody takes up again (a fetch whose caller
//! waited for it) tells nothing. Nor does a flow that was cut, or ended
//! with nothing kept: where its steps led is not reported then.

use kage_browser::contract::PageResult;
use kage_browser::ssrf;
use kage_core::domain::{Attempt, Render};
use kage_core::ids::PersonaId;
use kage_core::outcome::Outcome;
use url::Url;

use super::landing::host_of;
use super::{Course, Pipeline, Steps};
use crate::SchedulerError;
use crate::executor::{AttemptOutput, REDIRECT_DENIED, REDIRECT_SCOUT, same_page};

/// The reason of an attempt whose chain was too long: nothing of it is kept.
const TOO_MANY_REDIRECTS: &str = "too_many_redirects";

/// A host a page was read of, and its site.
type Elsewhere = (String, String);

impl Pipeline {
    /// Writes down what the persona of the last attempt read of other hosts
    /// on its way to the page, `read` being the addresses it went through.
    pub(super) async fn read_on_the_way(
        &self,
        course: &Course,
        read: &[Url],
    ) -> Result<(), SchedulerError> {
        let Some(persona) = course.last_persona.as_ref().map(|persona| persona.id) else {
            return Ok(());
        };
        let hosts = elsewhere(course, read);
        let mut steps = Steps::default();
        self.read_there(&mut steps, course, persona, &hosts).await
    }

    /// The same for the flow `persona` just ran: every page its tab went to,
    /// whichever step sent it there, and the tabs its page opened (whether one
    /// of those was answered is not reported: it counts as read). The
    /// sites its steps name are its own, counted when it began.
    pub(super) async fn read_in_a_flow(
        &self,
        steps: &mut Steps,
        course: &Course,
        persona: PersonaId,
        output: &AttemptOutput,
    ) -> Result<(), SchedulerError> {
        if kept_nothing(output.outcome(), output.reason.as_deref()) {
            return Ok(());
        }
        let hosts = elsewhere(course, &read_by_flow(output, &course.order.url));
        self.read_there(steps, course, persona, &hosts).await
    }

    /// The same for the attempts a request had before it was taken up again.
    /// A host whose page was counted when the attempt was made, or by an
    /// earlier claim, has seen the persona since the attempt began and is
    /// not counted again. An attempt older than `robots.scout_quarantine`
    /// keeps nobody from scouting any more: its persona may be the site's
    /// scout again.
    pub(super) async fn read_before(&self, course: &Course) -> Result<(), SchedulerError> {
        for attempt in &course.attempts {
            let Some(persona) = attempt.persona_id else {
                continue;
            };
            if attempt.finished_at < self.lately() {
                continue;
            }
            for (host, site) in elsewhere(course, &read_by(attempt)) {
                self.backend()
                    .read_since(persona, &host, attempt.started_at, attempt.finished_at)
                    .await?;
                self.no_scout_of(course, persona, &site).await?;
            }
        }
        Ok(())
    }

    /// Counts a page of each of `hosts` that `persona` read just now, and
    /// takes it off as the scout of their sites. In this order: a choice of
    /// a site's scout made in between finds the persona among the readers
    /// and leaves it alone.
    async fn read_there(
        &self,
        steps: &mut Steps,
        course: &Course,
        persona: PersonaId,
        hosts: &[Elsewhere],
    ) -> Result<(), SchedulerError> {
        let at = self.now();
        for (host, site) in hosts {
            steps.once(self.backend().led(persona, host, at)).await?;
            steps.once(self.no_scout_of(course, persona, site)).await?;
        }
        Ok(())
    }

    /// Takes `persona` off as the scout of `site`, when it is, unless a
    /// site's reader is its scout here.
    async fn no_scout_of(
        &self,
        course: &Course,
        persona: PersonaId,
        site: &str,
    ) -> Result<(), SchedulerError> {
        if course.order.scout || self.robots.own_scout {
            return Ok(());
        }
        if self.drop_scout(site, persona).await? {
            tracing::warn!(
                %site,
                %persona,
                "a redirect led a site's scout to one of its pages: it is the site's scout no more"
            );
        }
        Ok(())
    }

    /// Takes `persona` off as the scout of `site`, when it is. Held with the
    /// choice of the site's scout, so that no choice made at the same time
    /// is undone.
    async fn drop_scout(&self, site: &str, persona: PersonaId) -> Result<bool, SchedulerError> {
        let _one = self.desk.choosing(site).lock_owned().await;
        let scout = self.backend().scout(site).await?;
        if scout != Some(persona) {
            // An earlier try may have taken it off and lost the answer.
            self.desk.note_scout(site, scout);
            return Ok(false);
        }
        self.backend().clear_scout(site, persona).await?;
        self.desk.note_scout(site, None);
        Ok(true)
    }
}

/// The hosts of `read`, each once, that belong neither to the request's own
/// site nor to one a flow's step names: those counted the page when the
/// attempt was dispatched.
fn elsewhere(course: &Course, read: &[Url]) -> Vec<Elsewhere> {
    let mut hosts: Vec<Elsewhere> = Vec::new();
    for host in read.iter().map(host_of) {
        let site = kage_crawl::site::of_host(&host);
        let own = site == course.site || course.legs.iter().any(|leg| leg.site == site);
        if !host.is_empty() && !own && !hosts.iter().any(|(known, _)| *known == host) {
            hosts.push((host, site));
        }
    }
    hosts
}

/// Whether an attempt that ended so kept nothing of where it was led.
fn kept_nothing(outcome: Outcome, reason: Option<&str>) -> bool {
    outcome == Outcome::SsrfDenied || reason == Some(TOO_MANY_REDIRECTS)
}

/// The addresses a stored attempt read. Its last is none of them where
/// Kage's own client stopped at a redirect to it, or where a browser had no
/// answer from it.
fn read_by(attempt: &Attempt) -> Vec<Url> {
    let reason = attempt.reason.as_deref();
    if kept_nothing(attempt.outcome, reason) {
        return Vec::new();
    }
    let unread = match attempt.render {
        Render::Http => {
            attempt.outcome == Outcome::RobotsDenied
                || matches!(reason, Some(REDIRECT_DENIED | REDIRECT_SCOUT))
        }
        Render::Browser => attempt.status.is_none() && !attempt.outcome.is_success(),
    };
    let last = attempt.final_url.iter().filter(|_| !unread);
    attempt
        .redirects
        .iter()
        .chain(last)
        .filter_map(|url| Url::parse(url).ok())
        .collect()
}

/// The addresses a flow that began at `start` read: the documents of its
/// tab, which are those of every step, the hops of every page it captured
/// (all there is where the documents are not named, or not all), and the
/// tabs its page opened.
fn read_by_flow(output: &AttemptOutput, start: &Url) -> Vec<Url> {
    let steps = || output.flow.iter().flat_map(|flow| &flow.steps);
    let mut read = match output.page.as_deref() {
        Some(page) => read_of_page(page),
        None => output.chain(start),
    };
    for page in steps().filter_map(|step| step.capture.as_deref()) {
        read.extend(read_of_page(page));
    }
    let tabs = steps().flat_map(|step| &step.opened_tabs);
    read.extend(
        tabs.filter_map(|url| Url::parse(url).ok())
            .filter(|url| matches!(url.scheme(), "http" | "https")),
    );
    read
}

/// The addresses of a page a flow's tab showed that answered.
fn read_of_page(page: &PageResult) -> Vec<Url> {
    let silent = ssrf::unanswered_addresses(page);
    let hops = ssrf::capture_hops(page).into_iter().map(|(_, url)| url);
    let documents = page.documents.iter().flatten();
    hops.chain(documents.filter_map(|url| Url::parse(url).ok()))
        .filter(|url| matches!(url.scheme(), "http" | "https"))
        .filter(|url| !silent.iter().any(|silent| same_page(silent, url)))
        .collect()
}
