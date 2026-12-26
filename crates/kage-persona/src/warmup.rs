//! The first visits of a new persona (spec §6.1 step 5).
//!
//! The plan is `kage_core::persona::warmup`'s: which pages, in which
//! order, when. This module makes the visits. Each one is the persona's
//! own browser through its own proxy: a context is opened for the visit,
//! the page is loaded by typing its address with the behavior engine on
//! (a human dwell, a scroll, a wandering pointer, no click), and the
//! context is closed again, so that cookies, storage and history land in
//! the profile. The http path never warms up.
//!
//! - One visit per persona per sweep, and none outside the persona's
//!   active hours. With a scheduler in the process a visit asks its gate
//!   first ([`crate::contexts::BrowserGate`]): it takes a browser session
//!   only when one is free and real work does not want it, waits while
//!   the site's breaker is open, and what it finds is judged and counted
//!   like any attempt. Without one (a CLI command) there is one visit of
//!   the manager's own per engine at a time.
//! - Nothing is sent while a leak is on record or the proxy cannot carry
//!   traffic; the visit waits.
//! - A visit counts toward the persona's state on that site like any
//!   other request. A blocked one is recorded and cools that site for
//!   that persona only; it is never repeated and never escalated, and a
//!   later visit to the same site is skipped.
//! - A visit that was made or skipped is done, whatever it found. One that
//!   was never made is tried again: at the next sweep when the sidecar's
//!   browser did not open or was gone before the visit began, and after
//!   the wait between two visits
//!   (`personas.warmup.gap.median`) when the sidecar refused it as an
//!   invalid request (F310). Such a visit counts for nothing, the daily
//!   count included.
//!
//! A persona is ready for real work (`warmed_at`) after
//! `personas.warmup.min_visits` visits or `personas.warmup.max_wait`,
//! whichever is first, and makes the rest of its plan afterwards.

use jiff::SignedDuration;
use kage_browser::Navigation;
use kage_browser::contract::{
    BehaviorMode, BehaviorOptions, CaptureOptions, ConsentOptions, DwellMode, NavigateRequest,
    NavigationErrorCode, Wait, WaitUntil,
};
use kage_core::alert::AlertSeverity;
use kage_core::config::PatienceConfig;
use kage_core::domain::{Persona, PersonaState};
use kage_core::outcome::Outcome;
use kage_core::persona::pacing_factor;
use kage_core::persona::warmup::{self, PlannedVisit};
use kage_core::policy::Cooldowns;
use kage_core::seed::Seed;
use serde_json::json;

use crate::contexts::{Purpose, Via};
use crate::manager::PersonaManager;
use crate::{PersonaError, PersonaEvent};

/// How far down a warm-up visit scrolls, as a share of the page.
const SCROLL_DEPTH: (f64, f64) = (0.6, 0.9);

/// What a visit found, and the status it was answered with.
fn classify(navigation: &Navigation) -> (Outcome, Option<i64>) {
    let page = match navigation {
        Navigation::SsrfDenied { .. } => return (Outcome::SsrfDenied, None),
        Navigation::Page(page) => page,
    };
    let outcome = if let Some(error) = &page.error {
        match error.code {
            NavigationErrorCode::Timeout => Outcome::Timeout,
            NavigationErrorCode::NavigationFailed
            | NavigationErrorCode::ProxyFailed
            | NavigationErrorCode::Aborted => Outcome::ProviderError,
        }
    } else if page.challenge.interstitial {
        if page.challenge.resolved == Some(true) {
            Outcome::ChallengePassed
        } else {
            Outcome::ChallengeFailed
        }
    } else {
        match page.status {
            Some(429) => Outcome::RateLimited,
            Some(403) => Outcome::Forbidden,
            Some(status) if status >= 500 => Outcome::ProviderError,
            _ => Outcome::Ok,
        }
    };
    (outcome, page.status)
}

/// The navigation of one warm-up visit: typed into the address bar, read
/// like a person reads for as long as the persona's patience with this
/// page lasts. The document is captured for the classifier alone, as for
/// every page a browser reads (follow-up F85: without it every page came
/// back with no body and was judged an empty-body soft block); nothing of
/// it is stored or logged, the visit keeps its outcome and its status.
fn visit_request(
    persona: &Persona,
    visit: &PlannedVisit,
    timeout_ms: Option<u64>,
    patience: &PatienceConfig,
    consent: Option<ConsentOptions>,
) -> NavigateRequest {
    let seed = Seed::derive(
        "warmup-visit",
        &[persona.seed.as_bytes(), &visit.number.to_le_bytes()],
    );
    let patience = patience.draw(pacing_factor(&persona.seed), &seed);
    let (shallow, deep) = SCROLL_DEPTH;
    NavigateRequest {
        artifact_prefix: None,
        behavior: Some(BehaviorOptions {
            dwell: Some(DwellMode::Human),
            // A warm-up visit is a person reading (D35).
            mode: Some(BehaviorMode::Human),
            entry: None,
            patience_ms: u64::try_from(patience.as_millis()).ok(),
            scroll_depth: Some(seed.child("scroll").rng().uniform(shallow, deep)),
            seed: Some(seed.to_string()),
            wander: Some(true),
            // A warm-up visit answers a consent dialog as a human visit
            // does, as the site's policy says (F89; owner, 2026-12-21).
            consent,
        }),
        capture: CaptureOptions {
            file: Some(false),
            console: false,
            // The classifier reads the document, as the executor's pages.
            dom: true,
            links: None,
            pdf: None,
            raw: false,
            screenshot: None,
            xhr: None,
        },
        challenge_wait_ms: None,
        dwell_ms: None,
        max_body_bytes: None,
        max_file_bytes: None,
        // A warm-up visit names no tab: each starts in a fresh one (F96).
        tab: None,
        timeout_ms,
        url: visit.url.to_string(),
        wait: Wait {
            extra_ms: None,
            selector: None,
            until: WaitUntil::Load,
        },
    }
}

impl PersonaManager {
    /// Marks personas whose warm-up is over as ready, and makes the
    /// warm-up visits that are due. Returns how many visits were made or
    /// skipped.
    ///
    /// # Errors
    ///
    /// Fails when the store fails. A visit that fails is logged and the
    /// others still run.
    pub async fn warm_up_due(&self) -> Result<u32, PersonaError> {
        let config = &self.config.personas.warmup;
        let hours = config.active_hours.hours();
        let mut handled = 0;
        let now = self.now();
        self.memory().warmup_waits.retain(|_, until| *until > now);
        for mut persona in self.store.personas().list_live().await? {
            let plan = self.warmup_plan(&persona);
            let now = self.now();
            if persona.warmed_at.is_none()
                && warmup::ready(
                    plan.len(),
                    persona.warmup_visits,
                    persona.created_at,
                    now,
                    config,
                )
            {
                persona = self.mark_warmed(&persona).await?;
            }
            let next = usize::try_from(persona.warmup_visits)
                .ok()
                .and_then(|done| plan.get(done));
            let Some(visit) = next else {
                continue;
            };
            if persona.state != PersonaState::Active
                || visit.due_at > now
                || !hours.contains(now, &persona.timezone)
                || self.memory().warmup_waits.contains_key(&persona.id)
            {
                continue;
            }
            match self.warmup_visit(&persona, visit).await {
                Ok(true) => {
                    handled += 1;
                    // The visit that makes the persona ready says so at
                    // once, not a sweep later.
                    if persona.warmed_at.is_none()
                        && warmup::ready(
                            plan.len(),
                            persona.warmup_visits + 1,
                            persona.created_at,
                            self.now(),
                            config,
                        )
                    {
                        self.mark_warmed(&persona).await?;
                    }
                }
                Ok(false) => {}
                Err(error) => {
                    tracing::warn!(persona = %persona.id, %error, "a warm-up visit could not be made");
                    if matches!(&error, PersonaError::Browser(error) if error.is_invalid_request())
                        && let Ok(gap) = SignedDuration::try_from(config.gap.median.get())
                    {
                        // The next try is refused as well until someone
                        // changes something: not one a sweep.
                        self.memory()
                            .warmup_waits
                            .insert(persona.id, self.now() + gap);
                    }
                }
            }
        }
        Ok(handled)
    }

    async fn mark_warmed(&self, persona: &Persona) -> Result<Persona, PersonaError> {
        let now = self.now();
        let Some((first, updated)) = self
            .store
            .personas()
            .modify(persona.id, |persona| {
                let first = persona.warmed_at.is_none();
                if first {
                    persona.warmed_at = Some(now);
                }
                (first, persona.clone())
            })
            .await?
        else {
            return Err(PersonaError::NotFound(persona.id));
        };
        if first {
            self.event(
                persona.id,
                "persona_warmed",
                AlertSeverity::Info,
                json!({ "visits": updated.warmup_visits }),
            )
            .await;
            self.publish(PersonaEvent::Warmed {
                persona: persona.id,
            });
        }
        Ok(updated)
    }

    /// Makes one warm-up visit. `Ok(true)` when the visit is done (made,
    /// or skipped because the site cools for this persona or knows its
    /// address as a plain exit), `Ok(false)` when it has to wait. An error
    /// leaves the visit to be tried again: the sidecar's browser did not
    /// open, the navigation was refused as an invalid request or never
    /// began, or the store failed.
    #[allow(clippy::too_many_lines)] // One visit, from its route to what it counts for.
    async fn warmup_visit(
        &self,
        persona: &Persona,
        visit: &PlannedVisit,
    ) -> Result<bool, PersonaError> {
        let (proxy, endpoint) = match self.egress_for_page(persona, Via::Browser).await {
            Ok(route) => route,
            Err(
                PersonaError::ProxyNotUsable { .. }
                | PersonaError::EgressUnsafe
                | PersonaError::Held { .. },
            ) => return Ok(false),
            Err(error) => return Err(error),
        };
        let domain = visit.domain().to_owned();
        let domains = self.domains();
        // A site that knows the address as a plain exit is not visited from
        // it as a person either (F74).
        if self
            .store
            .site_exits()
            .was_exit_of(persona.id, &domain)
            .await?
            || !domains
                .eligibility(persona, &domain, None)
                .await?
                .is_eligible()
        {
            self.visit_done(persona, visit, "skipped", None).await?;
            return Ok(true);
        }
        // With a scheduler its gate decides; without one, one visit of
        // the manager's own per engine at a time.
        let (_permit, _one_at_a_time) = match self.gate() {
            Some(gate) => {
                let purpose = Purpose::Warmup { domain: &domain };
                match gate.reserve(persona, purpose).await {
                    Ok(permit) => (Some(permit), None),
                    Err(held) => {
                        tracing::debug!(persona = %persona.id, %domain, %held, "a warm-up visit waits");
                        return Ok(false);
                    }
                }
            }
            None => match self.browser_work(persona.engine).try_lock() {
                Ok(alone) => (None, Some(alone)),
                Err(_) => return Ok(false),
            },
        };
        let sidecar = self.sidecars.of(persona.engine);
        // A context another process runs is not visited on: the visit
        // waits (F241).
        let (lease, moved) = match self.open_own_browser(persona, &endpoint).await {
            Ok(opened) => opened,
            Err(PersonaError::Held { .. }) => return Ok(false),
            Err(error) => return Err(error),
        };
        // It may have begun to cool while its browser was waited for (F682).
        if let Err(error) = self.may_read(persona.id).await {
            lease.close().await;
            return match error {
                PersonaError::Held { .. } => Ok(false),
                error => Err(error),
            };
        }
        // A persona whose engine runs a newer browser visits as it was
        // moved and stored.
        let persona = moved.as_ref().unwrap_or(persona);
        let context = lease.context();
        let (counted, last_before) = domains.count_request(persona, &domain).await?;
        let timeout_ms =
            u64::try_from(self.config.selftest.browser.page_timeout.get().as_millis()).ok();
        let consent = self.gate().and_then(|gate| gate.consent());
        let navigation = sidecar
            .navigate_checked(
                context,
                &visit_request(
                    persona,
                    visit,
                    timeout_ms,
                    &self.config.browser.patience,
                    consent.clone(),
                ),
                &self.config.ssrf(),
                usize::try_from(self.config.http.max_redirects).unwrap_or(usize::MAX),
            )
            .await;
        // The visit's own browser is closed again, so that what it left
        // lands in the profile; one that real work had open stays open.
        if lease.reused() {
            lease.keep(false);
        } else {
            lease.close().await;
        }
        let navigation = match navigation {
            // Refused before anything left: no visit, and nothing to judge.
            Err(error) if error.was_not_done() => {
                domains
                    .take_back_request(persona, &domain, &counted, last_before)
                    .await?;
                return Err(error.into());
            }
            navigation => navigation,
        };
        if let Err(error) = &navigation {
            tracing::warn!(persona = %persona.id, %error, "a warm-up navigation failed");
        }
        // The request went out, or may have: the visit is done either way.
        let (outcome, status) = if let Some(gate) = self.gate() {
            gate.note_consent(persona, consent.as_ref(), navigation.as_ref());
            let judged = gate.judge(persona, &domain, navigation.as_ref()).await?;
            (judged.outcome, judged.status.map(i64::from))
        } else {
            let (outcome, status) = navigation
                .as_ref()
                .map_or((Outcome::ProviderError, None), classify);
            domains
                .record_outcome(
                    persona,
                    &domain,
                    outcome,
                    Cooldowns::default().after(outcome),
                )
                .await?;
            (outcome, status)
        };
        if matches!(outcome, Outcome::Ok | Outcome::ChallengePassed) {
            self.pool.report_traffic_ok(proxy.id);
        }
        self.visit_done(persona, visit, outcome.as_str(), status)
            .await?;
        Ok(true)
    }

    async fn visit_done(
        &self,
        persona: &Persona,
        visit: &PlannedVisit,
        outcome: &str,
        status: Option<i64>,
    ) -> Result<(), PersonaError> {
        self.store
            .personas()
            .modify(persona.id, |persona| {
                persona.warmup_visits = persona.warmup_visits.saturating_add(1);
            })
            .await?;
        self.event(
            persona.id,
            "persona_warmup_visit",
            if outcome == Outcome::Ok.as_str() || outcome == Outcome::ChallengePassed.as_str() {
                AlertSeverity::Info
            } else {
                AlertSeverity::Warning
            },
            json!({
                "number": visit.number,
                "domain": visit.domain(),
                "outcome": outcome,
                "status": status,
            }),
        )
        .await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;
    use kage_browser::Navigation;
    use kage_browser::contract::{
        DwellMode, EXAMPLES_JSON, NavigationError, NavigationErrorCode, PageResult,
    };
    use kage_core::config::PatienceConfig;
    use kage_core::domain::Engine;
    use kage_core::outcome::Outcome;
    use kage_core::persona::warmup::PlannedVisit;

    use super::{classify, visit_request};
    use crate::test_support::persona;

    fn page() -> PageResult {
        let examples: serde_json::Value = serde_json::from_str(EXAMPLES_JSON).unwrap();
        let mut page: PageResult =
            serde_json::from_value(examples["PageResult"][0].clone()).unwrap();
        page.error = None;
        page.status = Some(200);
        page.challenge.interstitial = false;
        page.challenge.resolved = None;
        page
    }

    fn outcome_of(change: impl FnOnce(&mut PageResult)) -> Outcome {
        let mut page = page();
        change(&mut page);
        classify(&Navigation::Page(Box::new(page))).0
    }

    #[test]
    fn a_visit_is_judged_by_what_the_browser_reports() {
        assert_eq!(
            classify(&Navigation::Page(Box::new(page()))),
            (Outcome::Ok, Some(200))
        );
        assert_eq!(outcome_of(|page| page.status = Some(404)), Outcome::Ok);
        assert_eq!(
            outcome_of(|page| page.status = Some(429)),
            Outcome::RateLimited
        );
        assert_eq!(
            outcome_of(|page| page.status = Some(403)),
            Outcome::Forbidden
        );
        assert_eq!(
            outcome_of(|page| page.status = Some(503)),
            Outcome::ProviderError
        );
        // An interstitial outranks the status it was served with.
        assert_eq!(
            outcome_of(|page| {
                page.status = Some(403);
                page.challenge.interstitial = true;
                page.challenge.resolved = Some(false);
            }),
            Outcome::ChallengeFailed
        );
        assert_eq!(
            outcome_of(|page| {
                page.challenge.interstitial = true;
                page.challenge.resolved = Some(true);
            }),
            Outcome::ChallengePassed
        );
        // A navigation that did not arrive.
        for (code, outcome) in [
            (NavigationErrorCode::Timeout, Outcome::Timeout),
            (NavigationErrorCode::ProxyFailed, Outcome::ProviderError),
            (
                NavigationErrorCode::NavigationFailed,
                Outcome::ProviderError,
            ),
            (NavigationErrorCode::Aborted, Outcome::ProviderError),
        ] {
            assert_eq!(
                outcome_of(|page| {
                    page.status = None;
                    page.error = Some(NavigationError {
                        code,
                        message: "did not arrive".to_owned(),
                        net_error: None,
                    });
                }),
                outcome
            );
        }
    }

    #[test]
    fn a_visit_is_typed_read_and_scrolled_and_captures_its_document_alone() {
        let persona = persona(Engine::Firefox, 156);
        let visit = |number| PlannedVisit {
            number,
            url: "https://de.wikipedia.org/wiki/Special:Random"
                .parse()
                .unwrap(),
            due_at: Timestamp::now(),
        };

        let patience = PatienceConfig::default();
        let request = visit_request(&persona, &visit(2), Some(45_000), &patience, None);

        assert_eq!(request.url, "https://de.wikipedia.org/wiki/Special:Random");
        assert_eq!(request.timeout_ms, Some(45_000));
        let behavior = request.behavior.clone().unwrap();
        // Without a gate to ask, no consent dialog is looked for; with the
        // site's options, the visit asks for them as they are (F89).
        assert_eq!(behavior.consent, None);
        let options = kage_browser::contract::ConsentOptions {
            answer: kage_browser::contract::ConsentSetting::Reject,
            sites: Vec::new(),
            look_ms: Some(0),
            platforms: Vec::new(),
            text: None,
        };
        let consenting = visit_request(
            &persona,
            &visit(2),
            Some(45_000),
            &patience,
            Some(options.clone()),
        );
        assert_eq!(consenting.behavior.unwrap().consent, Some(options));
        // A warm-up page is read as long as the persona's patience with it
        // lasts, like any page: drawn for this visit, at this persona's
        // pace, and never the same for the next.
        let drawn = behavior.patience_ms.unwrap();
        assert!((6_000..=240_000).contains(&drawn), "{drawn}");
        assert_eq!(
            drawn,
            u64::try_from(
                patience
                    .draw(
                        kage_core::persona::pacing_factor(&persona.seed),
                        &behavior
                            .seed
                            .as_deref()
                            .unwrap()
                            .parse::<kage_core::seed::Seed>()
                            .unwrap()
                    )
                    .as_millis()
            )
            .unwrap()
        );
        assert_eq!(behavior.dwell, Some(DwellMode::Human));
        assert_eq!(behavior.entry, None);
        assert_eq!(behavior.wander, Some(true));
        let depth = behavior.scroll_depth.unwrap();
        assert!((0.6..=0.9).contains(&depth), "{depth}");
        assert_eq!(behavior.seed.as_deref().map(str::len), Some(64));
        // The document, for the classifier, and nothing else (F85: with
        // nothing captured every page came back without a body).
        let capture = &request.capture;
        assert!(capture.dom);
        assert!(!capture.raw && !capture.console && capture.links.is_none());
        assert!(capture.screenshot.is_none() && capture.pdf.is_none() && capture.xhr.is_none());

        // The same visit is the same every time; another visit, and
        // another persona, behave differently.
        assert_eq!(
            request,
            visit_request(&persona, &visit(2), Some(45_000), &patience, None)
        );
        let other_visit = visit_request(&persona, &visit(3), Some(45_000), &patience, None)
            .behavior
            .unwrap();
        assert_ne!(other_visit.seed, behavior.seed);
        assert_ne!(other_visit.patience_ms, behavior.patience_ms);
        let other = self::persona(Engine::Firefox, 156);
        let other_persona = visit_request(&other, &visit(2), Some(45_000), &patience, None);
        assert_ne!(other_persona.behavior.unwrap().seed, behavior.seed);
    }
}
