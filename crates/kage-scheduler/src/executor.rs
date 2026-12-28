//! One attempt, on the http path or in the persona's browser (spec §8,
//! §9, §10).
//!
//! The scheduler decides who makes an attempt and when; an
//! [`AttemptExecutor`] makes it and says what the site answered.
//! [`PathExecutor`] is the real one.
//!
//! **Http path.** The persona's own client (its profile, its languages,
//! its cookie jar) fetches through the persona's egress. A later page of a
//! visit carries the persona's previous page on that site as `Referer`
//! when the policy's entry is `direct` and the caller gave none.
//!
//! **Browser path.** The persona's context is leased from the one owner of
//! contexts, the cookies its http jar holds for the origin are handed to
//! the browser, and the page is loaded with the behavior the domain policy
//! asks for: a human dwell, a scroll depth drawn from the attempt's seed,
//! a wandering pointer, and the policy's entry. A request may shorten that
//! ([`BehaviorWish`]) inside what the policy allows: less scrolling or
//! none, and a shorter dwell that is drawn anew for every attempt and
//! never falls below the policy's `min_dwell`. The pointer always wanders,
//! and a policy with `behavior_locked` ignores the request altogether. A detected interstitial is
//! given `browser.challenge_wait_ms` to resolve by itself. The redirect
//! chain is checked against the SSRF guard afterwards. After a page the
//! site served, the origin's cookies are handed to the http jar and the
//! browser stays open; after a block nothing is handed over and the
//! browser is closed: the persona leaves.
//!
//! **A flow** (spec §10.5) is a browser attempt that runs a script of steps
//! instead of loading one page: one visit by one persona, in its context,
//! under one grant. The sidecar is asked to pace it like a person (a dwell
//! with a wandering pointer after every page it arrives at, never below the
//! policy's `min_dwell`, and a drawn pause between its actions). Every
//! capture the flow brings back is checked against the SSRF guard like a
//! navigation's chain. The page it ends on is classified like any page: a
//! wall is a blocked attempt; a step that failed on a page that is no wall
//! is the script's failure, which no other persona would change.
//!
//! **Level 2** (spec §25) is the browser path as a still visit: the
//! persona's browser loads the page and nothing else (`behavior.mode:
//! still`): a typed entry, no input of any kind, no
//! scrolling, no patience, and a dwell drawn above the policy's
//! `min_dwell` ([`still_dwell`]). A crawl's next page at level 2 is still
//! clicked (the hand travels to the link and clicks, and nothing else).
//!
//! **Level 0** is no persona's: the plain client ([`kage_http::PlainClient`])
//! fetches through the forwarder under a plain credential, from the exit
//! the pipeline names: the host's connection, or the site's one plain exit
//! of the pool.
//!
//! Both paths end at the classifier with the signatures in force. A
//! success postpones the next health probe of the proxy it went through.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use jiff::Timestamp;
use kage_browser::contract::{
    BehaviorMode, BehaviorOptions, CaptureOptions, ConsentOptions, ConsentPlatform, ConsentSetting,
    ConsentSite, ConsentText, DwellMode, Entry, EntryOutcome, FlowAction, FlowBehavior, FlowEvent,
    FlowPace, FlowRequest, NavigateRequest, PageResult, Wait, WaitUntil,
};
use kage_browser::ssrf::DeniedHop;
use kage_browser::{BrowserError, Navigation, SidecarClient, navigation_bound, ssrf};
use kage_core::classifier::{Classification, Observation};
use kage_core::config::{BrowserConfig, Config};
use kage_core::domain::{Exit, Header, Level, Persona, Render, Timing};
use kage_core::ids::{PersonaId, ProxyId, RequestId};
use kage_core::outcome::Outcome;
use kage_core::pacing::Lognormal;
use kage_core::persona::{dwell, pacing_factor};
use kage_core::policy::{
    CONSENT_TEXT_ID, ConsentDialogs, ConsentPolicy, EffectivePolicy, SiteConsents,
};
use kage_core::schedule::politeness::Courtesy;
use kage_core::seed::Seed;
use kage_core::ssrf::{SsrfDenial, SsrfPolicy, check_url};
use kage_http::{
    CookieBackendError, FetchSpec, Fetched, Guard, HopExits, HopResolver, HopRules, HttpError,
    PlainClient, PlainSpec, Refusal, RequestKind, aside,
};
use kage_persona::{
    ContextRuns, Held, Lease as BrowserLease, PersonaError, PersonaManager, Via, probe_context,
};
use kage_proxy::PoolError;
use kage_store::StoreError;
use kage_store::repo::Lease;
use tokio::task::JoinSet;
use tracing::Instrument as _;
use url::Url;

use crate::forwarder::{
    Caller, Client, Denial, Denials, ForwarderEgress, Meter, PlainRoute, ProxySilence,
};
use crate::verdicts::{
    NoDocument, Verdicts, cookies_set, courtesy_of, no_document, observe_fetched, page_failure,
    site_error_answer, unanswered,
};

/// A scripted flow a browser attempt runs in place of loading one page
/// (spec §10.5).
#[derive(Debug, Clone, PartialEq)]
pub struct FlowPlan {
    /// The steps, as the sidecar takes them. The first is a `goto`.
    pub actions: Vec<FlowAction>,
    /// Whether typed text gets the occasional typo.
    pub typos: bool,
}

/// One finished step of a flow.
#[derive(Debug, Clone, PartialEq)]
pub struct FlowStep {
    /// Its position in the script.
    pub index: u32,
    /// Its action's name.
    pub action: String,
    /// Whether it succeeded.
    pub ok: bool,
    /// How long it took, its pacing included.
    pub duration_ms: u64,
    /// How much of that was the persona's dwell and thinking time.
    pub paced_ms: Option<u64>,
    /// Why it failed.
    pub error: Option<String>,
    /// What an `extract`, `screenshot` or `pdf` step captured.
    pub capture: Option<Box<PageResult>>,
    /// The addresses of the tabs the flow's page opened while the step ran
    /// (F184): the flow's, kept behind its page and closed with it. One too
    /// long to name is told of in words, with its origin (F414).
    pub opened_tabs: Vec<String>,
}

/// What a flow came to: the steps that ran, in order. The page it ended on
/// is the attempt's page.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FlowRun {
    /// The steps that ran; a flow ends at the first that fails.
    pub steps: Vec<FlowStep>,
    /// Whether every step succeeded.
    pub ok: bool,
}

impl FlowRun {
    /// The step that ended the flow, when one failed.
    pub fn failed(&self) -> Option<&FlowStep> {
        self.steps.iter().find(|step| !step.ok)
    }
}

/// What a failed step of a flow means for the attempt.
struct StepFailure {
    outcome: Outcome,
    reason: &'static str,
    courtesy: Courtesy,
    retryable: bool,
}

/// The way of an attempt to where it ended.
#[derive(Debug, Default)]
pub(crate) struct Way {
    /// The addresses it was led through: the one it asked for first.
    pub(crate) chain: Vec<Url>,
    /// The browser's own tries of https (spec §10.3), each with the place
    /// in `chain` of the `http` address it tried. Chrome asks a public host
    /// for such an address over https first and, where that comes to
    /// nothing, goes back to it by an internal 307, which it reports as a
    /// hop. Nobody sent it there, but it was asked for: a crawl's `deny`
    /// speaks of it (F53).
    pub(crate) tried: Vec<(usize, Url)>,
    /// The addresses the tab was sent to and that never answered
    /// ([`ssrf::unanswered_addresses`]): nothing of them was read. A
    /// crawl's `deny` speaks of them, since the tab did ask for them; they
    /// are no pages the persona read, and they are stored as no hops.
    pub(crate) unanswered: Vec<Url>,
}

impl Way {
    /// The way over `chain`, as `page` reports it, with the browser's own
    /// tries told apart. A try has two marks: the 307 from the https
    /// address back to the same `http` one, and no redirect that sent the
    /// tab from the `http` address to the https one, which a server's would
    /// be reported as.
    fn told_apart(mut chain: Vec<Url>, page: &PageResult) -> Self {
        let hop = |from: &Url, to: &Url, status: Option<i64>| {
            page.redirects.iter().any(|hop| {
                status.is_none_or(|status| hop.status == status)
                    && Url::parse(&hop.url).is_ok_and(|url| {
                        url == *from
                            && hop
                                .location
                                .as_deref()
                                .is_some_and(|at| url.join(at.trim()).is_ok_and(|at| at == *to))
                    })
            })
        };
        let own_try = |http: &Url, https: &Url| {
            let mut upgraded = http.clone();
            http.scheme() == "http"
                && upgraded.set_scheme("https").is_ok()
                && upgraded == *https
                && hop(https, http, Some(307))
                && !hop(http, https, None)
        };
        let mut tried = Vec::new();
        let mut at = 0;
        while let Some([before, between, after]) = chain.get(at..at + 3) {
            if before == after && own_try(before, between) {
                tried.push((at, between.clone()));
                chain.drain(at + 1..at + 3);
            } else {
                at += 1;
            }
        }
        Self {
            chain,
            tried,
            unanswered: Vec::new(),
        }
    }

    /// The way by the documents the page's tab went through (`documents`),
    /// `hops` being the way its redirects and the address it showed tell:
    /// `hops` itself where it names none.
    fn by_documents(hops: Self, page: &PageResult) -> Self {
        let parsed: Vec<Url> = page
            .documents
            .iter()
            .filter_map(|url| Url::parse(url).ok())
            .collect();
        // One that cannot be read is one the list does not name.
        let all_named = !page.documents_truncated && parsed.len() == page.documents.len();
        let asked: Vec<Url> = parsed
            .into_iter()
            .filter(|url| matches!(url.scheme(), "http" | "https"))
            .collect();
        // What the page was read from: the last that answered.
        let silent = ssrf::unanswered_addresses(page);
        let answered = |url: &&Url| !silent.iter().any(|silent| same_page(silent, url));
        let Some(latest) = asked.iter().rev().find(answered).or(asked.last()) else {
            return hops;
        };
        let redirected = |url: &Url| {
            page.redirects.iter().any(|hop| {
                Url::parse(&hop.url).is_ok_and(|from| {
                    same_page(&from, url)
                        || hop
                            .location
                            .as_deref()
                            .and_then(|to| from.join(to.trim()).ok())
                            .is_some_and(|to| same_page(&to, url))
                })
            })
        };
        // The last document is the one the page was read from, and a script
        // changes the address within its document's origin only: an address of
        // another one is where the tab went, whether or not the list names
        // it. A list that was cut names not every document, so that the
        // address shown may be one of the others.
        let written = hops.chain.last().filter(|shown| {
            all_named
                && shown.origin() == latest.origin()
                && !asked.iter().any(|document| same_page(document, shown))
                && !redirected(shown)
        });
        let known = hops.chain.len() - usize::from(written.is_some() && hops.chain.len() > 1);
        let mut chain: Vec<Url> = hops.chain.iter().take(1).cloned().collect();
        for document in &asked {
            if chain.last().is_none_or(|last| !same_page(last, document)) {
                chain.push(document.clone());
            }
        }
        // A hop the debugger alone saw (a redirect Chrome refused, F167) is
        // judged as well.
        for hop in hops.chain.iter().take(known).skip(1) {
            if !chain.iter().any(|known| same_page(known, hop)) {
                chain.push(hop.clone());
            }
        }
        let mut way = Self::told_apart(chain, page);
        // A try the redirects tell and the documents do not.
        for (place, https) in hops.tried {
            if !way.tried.iter().any(|(_, known)| *known == https) {
                let http = hops.chain.get(place);
                let place = http.and_then(|http| way.chain.iter().position(|url| url == http));
                way.tried.push((place.unwrap_or_default(), https));
            }
        }
        way
    }

    /// Takes the addresses that never answered out of the chain, but for the
    /// first, the one that was asked for. What stood on both sides of one is
    /// one page. The browser's own try of https is none of them.
    fn set_unanswered_apart(&mut self, page: &PageResult) {
        let mut silent = ssrf::unanswered_addresses(page);
        silent.retain(|url| !self.tried.iter().any(|(_, own)| same_page(own, url)));
        let mut chain: Vec<Url> = Vec::new();
        // Where each address of the chain stands afterwards.
        let mut places = Vec::new();
        for url in std::mem::take(&mut self.chain) {
            let goes = chain.last().is_some_and(|before| {
                same_page(before, &url) || silent.iter().any(|silent| same_page(silent, &url))
            });
            if !goes {
                chain.push(url);
            }
            places.push(chain.len() - 1);
        }
        for (place, _) in &mut self.tried {
            *place = places.get(*place).copied().unwrap_or_default();
        }
        self.chain = chain;
        self.unanswered = silent;
    }

    /// What is judged of the way, in the order it was asked: every address
    /// after the first, each of the browser's own tries after the address
    /// it tried, and at the end those that never answered. With each, how
    /// many of `chain` came before it.
    pub(crate) fn steps(&self) -> Vec<(usize, &Url)> {
        let mut steps = Vec::new();
        for (at, hop) in self.chain.iter().enumerate() {
            if at > 0 {
                steps.push((at, hop));
            }
            let own = self.tried.iter().filter(|(place, _)| *place == at);
            steps.extend(own.map(|(_, https)| (at + 1, https)));
        }
        let silent = self.unanswered.iter();
        steps.extend(silent.map(|url| (self.chain.len(), url)));
        steps
    }
}

/// Whether two addresses are one page's: the same but for a fragment,
/// which asks the site for nothing.
pub(crate) fn same_page(one: &Url, other: &Url) -> bool {
    one[..url::Position::AfterQuery] == other[..url::Position::AfterQuery]
}

/// Why an attempt ended whose flow stopped at a step that failed on a page
/// that is no wall: the script's failure, which is not tried again.
pub const FLOW_STEP_FAILED: &str = "flow_step_failed";

/// Why an attempt ended whose flow was about to act for the first time and
/// was not let: Kage could not write down in time that it does, or no longer
/// holds its job. Nothing was sent, and it is tried again (F388).
pub(crate) const FLOW_NOT_PERMITTED: &str = "flow_not_permitted";

/// The pauses between the tries to take back the mark of a flow that did not
/// act, where the database cannot be reached.
const UNMARK_PAUSES: [Duration; 3] = [
    Duration::from_millis(250),
    Duration::from_secs(1),
    Duration::from_secs(3),
];

/// Reads what a failed step means from its error. A `goto` that did not
/// arrive names the navigation error the sidecar classified; everything
/// else (a selector that is not there, an assertion, the step's own time)
/// is the script's, and another persona would not change it. So is a
/// `goto` that stopped at the site's own error answer (`page`, the flow's
/// last page, is [`site_error_answer`]): the site answered, as it answers
/// a `goto` to the same page with a body (QA round three, browser-02).
fn step_failure(error: &str, page: &PageResult) -> StepFailure {
    let code = error.split(':').next().unwrap_or_default();
    match code {
        "navigation_failed" if site_error_answer(page) => StepFailure {
            outcome: Outcome::ProviderError,
            reason: FLOW_STEP_FAILED,
            courtesy: Courtesy::Answered,
            retryable: false,
        },
        "timeout" => StepFailure {
            outcome: Outcome::Timeout,
            reason: "timeout",
            courtesy: Courtesy::ServerError,
            retryable: true,
        },
        "proxy_failed" => StepFailure {
            outcome: Outcome::ProviderError,
            reason: "proxy_failed",
            courtesy: Courtesy::NotTheSite,
            retryable: true,
        },
        // As a visit to the same address says it.
        "navigation_failed" => StepFailure {
            outcome: Outcome::ProviderError,
            reason: "navigation_failed",
            courtesy: Courtesy::ServerError,
            retryable: true,
        },
        FLOW_NOT_PERMITTED => StepFailure {
            outcome: Outcome::ProviderError,
            reason: FLOW_NOT_PERMITTED,
            courtesy: Courtesy::NotTheSite,
            retryable: true,
        },
        _ => StepFailure {
            outcome: Outcome::ProviderError,
            reason: FLOW_STEP_FAILED,
            courtesy: Courtesy::Answered,
            retryable: false,
        },
    }
}

/// Why an attempt ended whose flow's tab closed before the flow was done: it
/// is not tried again (F336).
pub(crate) const TAB_CLOSED: &str = "tab_closed";

/// Why an attempt ended whose browser ended before the flow was done: it is
/// tried again (F336), unless the flow had acted ([`AttemptOutput::acted`]).
const BROWSER_ENDED: &str = "browser_ended";

/// Why an attempt ended whose page or flow the sidecar answered with more
/// than Kage reads of an answer ([`kage_browser::MAX_ANSWER_BYTES`]). It is
/// not tried again: the site served all of it, and would again to the next
/// persona, and a flow has acted (F304).
pub(crate) const ANSWER_TOO_LARGE: &str = "answer_too_large";

/// What took a flow's tab away before the flow was done (F336).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gone {
    /// Only the tab closed: Firefox lets a page close it.
    Tab,
    /// The browser ended, and its tabs with it.
    Browser,
}

impl Gone {
    /// Reads the sidecar's words for it, which a failed step and the flow's
    /// last page begin with.
    fn of(words: &str) -> Option<Self> {
        match words.split(':').next() {
            Some(TAB_CLOSED) => Some(Self::Tab),
            Some(BROWSER_ENDED) => Some(Self::Browser),
            _ => None,
        }
    }

    /// What it means for the attempt: no failure of the site's or the
    /// script's. A page that closes its tab closes the next persona's too; a
    /// browser that ended says nothing of the page.
    fn failure(self) -> StepFailure {
        StepFailure {
            outcome: Outcome::ProviderError,
            reason: match self {
                Self::Tab => TAB_CLOSED,
                Self::Browser => BROWSER_ENDED,
            },
            courtesy: Courtesy::NotTheSite,
            retryable: self == Self::Browser,
        }
    }
}

/// Why a flow did not do what was asked, whatever the page it stopped on
/// looks like: a step failed, or its tab was gone before the last page was
/// read, though every step had succeeded. `None` for a flow that did.
fn flow_failure(flow: &FlowRun, page: &PageResult) -> Option<StepFailure> {
    let Some(failed) = flow.failed() else {
        let error = page.error.as_ref()?;
        return Gone::of(&error.message).map(Gone::failure);
    };
    let error = failed.error.as_deref().unwrap_or_default();
    Some(Gone::of(error).map_or_else(|| step_failure(error, page), Gone::failure))
}

/// A browser attempt that did not come to a page: what it ended with. Its
/// context is closed.
type Failed = Box<AttemptOutput>;

/// How much longer than its own budget a flow is waited for: the sidecar
/// answers when the budget ran out, a little after it.
const BROWSER_GRACE: Duration = Duration::from_secs(20);

/// How long the answer of an attempt waits for its browser to close. A
/// sidecar says within 15 s whether a browser ended, so only one that does
/// not answer is cut short here: the closing goes on, nobody has the persona
/// until it is over, and who asked has the answer meanwhile.
const CLOSE_ANSWER: Duration = Duration::from_secs(20);

/// Closes an attempt's context, waited for within [`CLOSE_ANSWER`].
async fn leave(lease: BrowserLease) {
    let context = lease.context();
    if tokio::time::timeout(CLOSE_ANSWER, lease.close())
        .await
        .is_err()
    {
        tracing::warn!(%context, "a context takes long to close; the attempt ends without waiting for it");
    }
}

/// How much longer a navigation is waited for than the sidecar's client
/// waits for it ([`navigation_bound`]): the client gives up first and says
/// why.
const NAVIGATION_GRACE: Duration = Duration::from_secs(5);

/// The longest dwell a request can fix: the contract's own limit.
const MAX_FIXED_DWELL: Duration = Duration::from_secs(120);

/// What a request asks of a persona's behavior on a browser page (spec
/// §16.4). What it leaves out is the domain policy's.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct BehaviorWish {
    /// How far down the page to scroll, from 0 to 1; 0 for no scrolling.
    pub scroll_depth: Option<f64>,
    /// The median of the time spent on the page after it loaded.
    pub dwell: Option<Duration>,
}

impl BehaviorWish {
    /// Whether the request asks for anything at all.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// How a persona arrives at a page when whoever asks knows what it has
/// been reading (a crawl's next page, spec §13).
///
/// Nothing of it is forged: a link is followed only from a page that
/// holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Arrival {
    /// Nothing the persona has been reading leads to the page: its address
    /// is typed, and on neither path the request names a page it came
    /// from.
    Typed,
    /// A page the persona has been reading holds a link to it. In a
    /// browser the persona clicks that link: on the page that is open, or
    /// after going back to it. A tab that does not hold the page, or a
    /// page that does not hold the link, and the address is typed instead.
    /// On the http path, which has no tab, the request carries the page as
    /// its `Referer`, as the click would.
    Link {
        /// The page that holds the link.
        from: Url,
        /// How many entries of its tab the browser goes back at most to
        /// find that page; 0 for the open page only.
        max_backs: u32,
    },
}

/// How an attempt reached its page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reached {
    /// The address was typed: no `Referer`, `Sec-Fetch-Site: none`.
    Typed,
    /// A link on a page the persona had been reading was followed.
    Link {
        /// How many entries of its tab the browser went back before the
        /// click, 0 when the open page held the link; `None` on the http
        /// path, which has no tab to go back in.
        backs: Option<u32>,
    },
}

/// The behavior a browser attempt was asked for, and whose it was.
#[derive(Debug, Clone, PartialEq)]
pub struct BehaviorApplied {
    /// Whether any of it was the request's.
    pub from_request: bool,
    /// Whether the request asked for behavior that the policy's lock
    /// overrode.
    pub request_ignored: bool,
    /// How far the page is scrolled; `None` for no scrolling.
    pub scroll_depth: Option<f64>,
    /// The dwell drawn for this attempt around a request's median or, at
    /// level 2, above the policy's floor; `None` for the persona's own
    /// (a page's is drawn by [`navigation_for`], a flow's by the sidecar).
    pub dwell: Option<Duration>,
    /// How long the persona goes on scrolling this page at most: drawn for
    /// this attempt from its seed, at the persona's pace (follow-up F44).
    /// `None` for a flow, which scrolls where its steps say.
    pub patience: Option<Duration>,
    /// The seed of the attempt, from which all of it was drawn.
    pub seed: Seed,
}

/// What one attempt of a plain client (level 0) is asked to do.
#[derive(Debug, Clone)]
pub struct PlainJob {
    /// The request the attempt belongs to.
    pub request: RequestId,
    /// 1 for the first attempt, 2 for the second, and so on.
    pub n: u32,
    /// Where it leaves from: the host's connection, or the site's plain
    /// exit of the pool.
    pub route: PlainRoute,
    /// Where every other site's plain traffic leaves from: a redirect hop
    /// to another site is asked for from that site's exit, or not at all
    /// (F166). `None` asks every hop from `route`.
    pub sites: Option<Arc<dyn SiteExits>>,
    /// The page.
    pub url: Url,
    /// `GET`, `HEAD` or `POST`.
    pub method: http::Method,
    /// The caller's headers, as given.
    pub headers: Vec<(String, String)>,
    /// The caller's body, as given.
    pub body: Option<Bytes>,
    /// The host.
    pub domain: String,
    /// Longest the attempt may take.
    pub timeout: Duration,
    /// The largest body kept.
    pub max_body_bytes: Option<u64>,
    /// Who says whether a redirect's target may be asked for (F53); `None`
    /// for the SSRF guard alone.
    pub hop_rules: Option<Arc<dyn HopRules>>,
}

/// Where a site's plain traffic leaves from (spec §25, D50): under the pool
/// the site's own plain exit, else its scout's proxy; the host's connection
/// under `egress.plain: host`. The pipeline knows it; a plain attempt asks
/// it for the exit of a redirect hop to another site (F166).
#[async_trait]
pub trait SiteExits: Send + Sync + fmt::Debug {
    /// The route of `site`'s plain traffic, whose page `url` is; `None` when
    /// that address cannot carry traffic now.
    ///
    /// # Errors
    ///
    /// Why it could not be found out.
    async fn route_of(&self, site: &str, url: &Url) -> Result<Option<PlainRoute>, String>;
}

/// The exits of one plain attempt's redirect hops (F166): a hop to the
/// request's own site leaves where the request does; a hop to another site
/// from that site's own plain exit, through a plain client of that exit.
struct AttemptExits<'a> {
    executor: &'a PathExecutor,
    egress: &'a ForwarderEgress,
    sites: &'a dyn SiteExits,
    /// The request's own site and route.
    home: (String, PlainRoute),
    /// The clients of the other routes a hop left by.
    used: Mutex<Vec<(PlainRoute, Arc<PlainClient>)>>,
    /// The route of the last hop: where a fetch that failed did so (F644).
    last: Mutex<PlainRoute>,
}

impl AttemptExits<'_> {
    /// The routes other than the request's own that a hop left by.
    fn routes(&self) -> Vec<PlainRoute> {
        self.used
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(route, _)| *route)
            .collect()
    }

    /// The route the last hop was asked for by.
    fn last(&self) -> PlainRoute {
        *self.last.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn leaves_by(&self, route: PlainRoute) {
        *self.last.lock().unwrap_or_else(PoisonError::into_inner) = route;
    }
}

#[async_trait]
impl HopExits for AttemptExits<'_> {
    async fn client_for(&self, url: &Url) -> Result<Option<Arc<PlainClient>>, String> {
        self.leaves_by(self.home.1);
        let Some(host) = host_of(url) else {
            return Ok(None);
        };
        let site = kage_crawl::site::of_host(&host);
        if site == self.home.0 {
            return Ok(None);
        }
        let route = self
            .sites
            .route_of(&site, url)
            .await?
            .ok_or_else(|| format!("the plain exit of {site} cannot carry traffic now"))?;
        if route == self.home.1 {
            return Ok(None);
        }
        self.leaves_by(route);
        if let Some((_, client)) = self
            .used
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|(used, _)| *used == route)
        {
            return Ok(Some(Arc::clone(client)));
        }
        let endpoint = self.egress.plain_endpoint(route);
        let client = self
            .executor
            .manager
            .http()
            .plain(&endpoint, &self.executor.plain_user_agent)
            .map_err(|error| error.to_string())?;
        let client = Arc::new(client);
        tracing::debug!(
            site,
            exit = route.exit().as_str(),
            "a redirect hop to another site leaves from that site's exit"
        );
        self.used
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((route, Arc::clone(&client)));
        Ok(Some(client))
    }
}

impl PlainJob {
    /// The connection the attempt leaves through.
    pub const fn exit(&self) -> Exit {
        self.route.exit()
    }
}

/// What one attempt is asked to do.
#[derive(Debug, Clone)]
pub struct AttemptJob {
    /// The request the attempt belongs to.
    pub request: RequestId,
    /// 1 for the first attempt, 2 for the second, and so on.
    pub n: u32,
    /// The persona that makes it.
    pub persona: Persona,
    /// The level of the request: 1 to 3 (level 0 is a [`PlainJob`]).
    pub level: Level,
    /// The path.
    pub render: Render,
    /// The page.
    pub url: Url,
    /// `GET`, `HEAD` or `POST`; a browser attempt is always a navigation.
    pub method: http::Method,
    /// What the request is on the http path: a navigation, a `fetch()` or
    /// an `XMLHttpRequest`.
    pub kind: RequestKind,
    /// What the request asks of the behavior on a browser page.
    pub behavior: Option<BehaviorWish>,
    /// The caller's headers (http path).
    pub headers: Vec<(String, String)>,
    /// The request body (http path).
    pub body: Option<Bytes>,
    /// The host: the key of policy and pacing.
    pub domain: String,
    /// The seed of the attempt: the behavior of a browser attempt and the
    /// pauses of an http attempt are drawn from it and the persona's own.
    pub seed: Seed,
    /// Longest the attempt may take.
    pub timeout: Duration,
    /// The domain's policy.
    pub policy: EffectivePolicy,
    /// Whether this page starts a visit of the persona to the domain.
    pub starts_visit: bool,
    /// Whether the persona is still visiting the domain after this page.
    pub keeps_visiting: bool,
    /// What a browser attempt captures besides the document.
    pub capture: CaptureOptions,
    /// What a browser attempt waits for.
    pub wait: Wait,
    /// The largest body kept.
    pub max_body_bytes: Option<u64>,
    /// How much of a document a browser hands over to be judged, where that
    /// is more than is kept: it is cut to `max_body_bytes` after the
    /// verdict ([`handed_over`], F88).
    pub judged_bytes: Option<u64>,
    /// Who says whether a redirect's target may be asked for (http path,
    /// F53); `None` for the SSRF guard alone. A browser follows by itself:
    /// where it was led is judged after the fact.
    pub hop_rules: Option<Arc<dyn HopRules>>,
    /// The flow a browser attempt runs in place of loading `url`, which
    /// is then where the flow starts.
    pub flow: Option<FlowPlan>,
    /// The lease the request's job is held under: a flow is let act only
    /// while it is (F388). `None` for the request of no job.
    pub lease: Option<Lease>,
    /// How the persona arrives, when whoever asks knows what it has been
    /// reading; `None` leaves it to the path: a typed address in a
    /// browser, the page before as `Referer` on the http path.
    pub arrival: Option<Arrival>,
    /// The tab a browser attempt runs in (F96): a crawl's pages name their
    /// job and share one tab, so that the next page is reached by a click
    /// on the page before, which the tab still holds. `None`, as for every
    /// other request, and the attempt starts in a fresh tab that holds
    /// nothing of what came before it.
    pub tab: Option<String>,
    /// What a human visit answers a consent dialog, with the recognisers
    /// in force when the attempt was made ([`consent_options`], F89);
    /// `None` where no site's dialog is answered or no recogniser is
    /// configured. A still visit (level 2) answers none, whatever this
    /// holds.
    pub consent: Option<ConsentOptions>,
}

/// What an attempt came to.
#[derive(Debug, Clone)]
pub struct AttemptOutput {
    /// The classifier's verdict, or the failure in its shape.
    pub classification: Classification,
    /// What the end says about the site's health.
    pub courtesy: Courtesy,
    /// Why the attempt ended as it did when the site did not say.
    pub reason: Option<String>,
    /// The status of the final response, when one arrived.
    pub status: Option<u16>,
    /// The URL after redirects, when a response arrived.
    pub final_url: Option<String>,
    /// The headers of the final response.
    pub headers: Vec<Header>,
    /// Every URL visited before the final one, in order.
    pub redirects: Vec<String>,
    /// Time per phase.
    pub timing: Timing,
    /// The page as the browser returned it (browser path).
    pub page: Option<Box<PageResult>>,
    /// What the http path fetched (http path).
    pub fetched: Option<Box<Fetched>>,
    /// Cookies handed from the http jar to the browser before the page.
    pub cookies_to_browser: Option<usize>,
    /// Cookies handed from the browser to the http jar after the page.
    pub cookies_to_http: Option<usize>,
    /// The behavior the browser was asked for (browser path).
    pub behavior: Option<BehaviorApplied>,
    /// The steps of the flow, when the attempt ran one.
    pub flow: Option<FlowRun>,
    /// How the page was reached; `None` when the attempt asked the site
    /// for nothing, and for a flow.
    pub reached: Option<Reached>,
    /// Every URL the http path's client sent a request to when the attempt
    /// failed, the hop it failed on included (empty otherwise, and for a
    /// browser, whose chain is in `page`): the attempt's own targets for
    /// telling whose failure it was (`whose_failure`), never returned.
    pub asked: Vec<Url>,
    /// The callers besides the attempt's own whose credential its requests
    /// left under at the forwarder: the exits a level 0 redirect to another
    /// site left by (F166). Never returned.
    pub asked_by: Vec<Caller>,
    /// Whether the attempt ended before its browser was open or its client
    /// was made, or as its first tunnel was kept from the site: it failed, and
    /// asked no site for anything (F422, F439, F450, F459). Never returned.
    pub unopened: bool,
    /// Whether the attempt's flow was let act (F388): `requests.acted_at`
    /// says so, or nobody can tell that it did not act. The request is not
    /// tried again then, whatever the attempt came to. Never returned.
    pub acted: bool,
}

impl AttemptOutput {
    /// An attempt that ended without the site's answer.
    pub fn failed(outcome: Outcome, reason: &str, courtesy: Courtesy) -> Self {
        Self {
            classification: unanswered(outcome, reason),
            courtesy,
            reason: Some(reason.to_owned()),
            status: None,
            final_url: None,
            headers: Vec::new(),
            redirects: Vec::new(),
            timing: Timing::default(),
            page: None,
            fetched: None,
            cookies_to_browser: None,
            cookies_to_http: None,
            behavior: None,
            flow: None,
            reached: None,
            asked: Vec::new(),
            asked_by: Vec::new(),
            unopened: false,
            acted: false,
        }
    }

    /// What a page a browser returned came to, as the classifier judged
    /// it: for a capture that is no attempt of its own (a flow's capture
    /// point).
    pub fn of_page(page: Box<PageResult>, classification: Classification) -> Self {
        let status = page.status.and_then(|status| u16::try_from(status).ok());
        Self {
            courtesy: courtesy_of(classification.outcome, status),
            classification,
            reason: None,
            status,
            final_url: Some(page.final_url.clone()),
            headers: page
                .headers
                .iter()
                .map(|header| Header {
                    name: header.name.clone(),
                    value: header.value.clone(),
                })
                .collect(),
            redirects: page.redirects.iter().map(|hop| hop.url.clone()).collect(),
            timing: timing_of(&page),
            page: Some(page),
            fetched: None,
            cookies_to_browser: None,
            cookies_to_http: None,
            behavior: None,
            flow: None,
            reached: None,
            asked: Vec::new(),
            asked_by: Vec::new(),
            unopened: false,
            acted: false,
        }
    }

    /// The body of the main response as the site sent it: the raw body of
    /// the page a browser loaded, else the body the http path fetched
    /// (levels 0 and 1). `None` when the attempt brought neither. What
    /// reads a file the site sent (a sitemap) reads it from
    /// here, at every level (F99).
    pub fn sent_body(&self) -> Option<Vec<u8>> {
        match self.page.as_deref() {
            Some(page) => page.raw_body.as_ref().and_then(crate::archive::bytes_of),
            None => self.fetched.as_deref().map(|fetched| fetched.body.to_vec()),
        }
    }

    /// Whether a browser saved the answer as a file and showed no page of
    /// it (the reason `download`, F120). The raw body of the page is that
    /// file then, read from the browser's own download, in both engines
    /// alike (F225).
    pub fn saved_file(&self) -> bool {
        self.page.is_some() && self.reason.as_deref() == Some("download")
    }

    /// Whether the body of the response was cut at `max_body_bytes`
    /// (spec §9, F122): the document the browser serialized, or the body
    /// it or the http path read.
    pub fn body_cut(&self) -> bool {
        match self.page.as_deref() {
            Some(page) => {
                page.dom_truncated || page.raw_body.as_ref().is_some_and(|body| body.truncated)
            }
            None => self
                .fetched
                .as_deref()
                .is_some_and(|fetched| fetched.truncated),
        }
    }

    /// The addresses the attempt went through: `start`, the one it asked
    /// for, then every one it was led to, the last being where it ended or
    /// was stopped. For a browser these are the documents its tab asked for
    /// (`documents`) and the hops of their redirects; an address a script only
    /// wrote into the address bar (`history.pushState`) asked the site for
    /// nothing and is none of them. Where the page names no documents, or not
    /// all of them, the address shown at capture is taken as one the tab went
    /// to, beside those it does name (F53). So is a flow's page, whose documents are
    /// those of every step: the flow's legs account for their sites.
    pub(crate) fn chain(&self, start: &Url) -> Vec<Url> {
        self.way(start).chain
    }

    /// [`Self::chain`] with what is judged by other rules beside it.
    pub(crate) fn way(&self, start: &Url) -> Way {
        let mut chain = vec![start.clone()];
        match self.page.as_deref() {
            Some(page) => {
                let mut hops = chain.clone();
                hops.extend(
                    ssrf::chain_hops(page)
                        .into_iter()
                        .skip(1)
                        .map(|(_, url)| url),
                );
                let hops = Way::told_apart(hops, page);
                if self.flow.is_some() {
                    return hops;
                }
                let mut way = Way::by_documents(hops, page);
                way.set_unanswered_apart(page);
                return way;
            }
            None => chain.extend(
                self.redirects
                    .iter()
                    .skip(1)
                    .chain(&self.final_url)
                    .filter_map(|url| Url::parse(url).ok())
                    .filter(|url| url != start || self.redirects.len() > 1),
            ),
        }
        Way {
            chain,
            ..Way::default()
        }
    }

    /// Whether the http path's client stopped at a redirect without asking
    /// for where it pointed (F53): its `final_url` is that address, which
    /// is none of those it asked.
    pub(crate) fn stopped_at_hop(&self) -> bool {
        self.page.is_none()
            && !self.asked.is_empty()
            && self
                .final_url
                .as_deref()
                .is_some_and(|hop| !self.asked.iter().any(|asked| asked.as_str() == hop))
    }

    /// Whether an attempt that counts as never made asked its site for
    /// something all the same: its client stopped at a redirect
    /// ([`Self::stopped_at_hop`]), or its browser was led on by one, or ran a
    /// flow, before it got no further.
    pub(crate) fn asked_before_it_stopped(&self) -> bool {
        let led_on = self
            .page
            .as_deref()
            .is_some_and(|page| !page.redirects.is_empty());
        self.stopped_at_hop() || led_on || self.flow.is_some()
    }

    /// Turns the attempt into one whose page may not be had: it was read
    /// over `hop`, which a rule keeps the request from (F53). Nothing that
    /// was read is kept; `final_url` names the hop, and `redirects` the
    /// addresses before it.
    pub(crate) fn bar(&mut self, reason: &str, before: &[Url], hop: &Url) {
        self.classification = unanswered(Outcome::ProviderError, reason);
        self.classification.retryable = false;
        self.reason = Some(reason.to_owned());
        self.status = None;
        self.headers.clear();
        self.final_url = Some(hop.to_string());
        self.redirects = before.iter().map(Url::to_string).collect();
        self.fetched = None;
        if let Some(page) = self.page.as_deref_mut() {
            ssrf::drop_captures(page);
        }
    }

    /// The same failure, but one no other persona would change.
    #[must_use]
    pub fn finally(mut self) -> Self {
        self.classification.retryable = false;
        self
    }

    /// The outcome.
    pub const fn outcome(&self) -> Outcome {
        self.classification.outcome
    }
}

/// Makes attempts.
#[async_trait]
pub trait AttemptExecutor: Send + Sync + fmt::Debug {
    /// Makes one attempt and says what it came to. An attempt never fails
    /// as a call: what went wrong is its outcome.
    async fn run(&self, job: &AttemptJob) -> AttemptOutput;

    /// Makes one attempt of a plain client (level 0), as [`Self::run`].
    async fn plain(&self, job: &PlainJob) -> AttemptOutput;

    /// Waits until what a cut attempt left running in the persona's
    /// browser is over (QA round three, flows-01): a flow's cancel hangs up
    /// on the sidecar, which finishes the step under way on the persona's
    /// context (spec §16.6), so the persona is not given other work before
    /// that context runs nothing again. Bounded from the cut by what the
    /// flow's step could still take, the attempt's whole time and the
    /// browser's grace: what the attempt spent before the cut (opening the
    /// context, its cookies, a wait for a busy context) does not shorten
    /// it, and the wait ends as soon as the context is free. An executor
    /// with no browser has nothing to wait for.
    async fn settle(&self, job: &AttemptJob) {
        let _ = job;
    }
}

/// How often a context the sidecar called busy is asked again.
const BUSY_POLL: Duration = Duration::from_secs(1);

/// Waits, at most `bound`, until the context runs no operation in its
/// sidecar (spec §10.1: one operation at a time, a second one refused
/// `context_busy`), asked with [`probe_context`]. `true` once the context
/// is free, gone, or the sidecar cannot say; `false` when it is still busy
/// at the bound.
async fn context_free(sidecar: &SidecarClient, context: uuid::Uuid, bound: Duration) -> bool {
    wait_for_context(sidecar, context, bound, true).await
}

/// [`context_free`] for a context this process is to own (F241): `true`
/// only once the sidecar says the context runs nothing. A sidecar that
/// cannot say is asked again until the bound: owning is for the process's
/// life, and a busy browser that starves its sidecar is just what keeps
/// the probe from an answer (review of #114).
async fn context_released(sidecar: &SidecarClient, context: uuid::Uuid, bound: Duration) -> bool {
    wait_for_context(sidecar, context, bound, false).await
}

/// Asks what the context runs once a [`BUSY_POLL`] until it runs nothing,
/// or the sidecar cannot say and `unknown_is_free`; `false` at the bound,
/// which no probe outlasts ([`probe_context`]).
async fn wait_for_context(
    sidecar: &SidecarClient,
    context: uuid::Uuid,
    bound: Duration,
    unknown_is_free: bool,
) -> bool {
    let deadline = tokio::time::Instant::now() + bound;
    let mut said = false;
    loop {
        // Each probe within what is left of the bound, so that a sidecar
        // that does not answer keeps nobody past it (review of #114).
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match probe_context(sidecar, context, left).await {
            ContextRuns::Nothing => return true,
            ContextRuns::Unknown(_) if unknown_is_free => return true,
            ContextRuns::Unknown(reason) => {
                // Once a wait: an attempt that gives up names the context
                // busy, and this says why it may not have been.
                if !said {
                    tracing::warn!(
                        %context,
                        %reason,
                        "the sidecar could not say what the persona's context runs: asking again"
                    );
                    said = true;
                }
            }
            ContextRuns::Operation => {}
        }
        if tokio::time::Instant::now() + BUSY_POLL > deadline {
            return false;
        }
        tokio::time::sleep(BUSY_POLL).await;
    }
}

/// The dwell of a still visit (level 2, spec §25): drawn from the
/// attempt's seed above the policy's `min_dwell` (`floor`), a median of one
/// and a half times the floor and a 95th percentile of three times it, so
/// that no two pages are left at the same instant and the visit replays. A
/// draw below the floor is drawn again, never raised to it.
pub fn still_dwell(floor: Duration, seed: &Seed) -> Duration {
    let cap = MAX_FIXED_DWELL.as_secs_f64() * 1000.0;
    let floor_ms = (floor.as_secs_f64() * 1000.0).clamp(1.0, cap / 3.0);
    let shape = Lognormal {
        median: 1.5 * floor_ms,
        p95: 3.0 * floor_ms,
        min: None,
        max: Some(cap),
    };
    let mut rng = seed.child("still-dwell").rng();
    for _ in 0..64 {
        let value = shape.sample(&mut rng);
        if value >= floor_ms {
            return Duration::from_secs_f64(value / 1000.0);
        }
    }
    floor
}

/// The behavior of a level-2 page (spec §25): a still visit, typed, with
/// the dwell of [`still_dwell`]. With `link`, the page is a crawl's next
/// one and is reached by a click there (the hand travels to the link and
/// clicks, and nothing else: no reading scroll, no wander, no patience).
/// No request changes any of it.
pub fn still_behavior(
    policy: &EffectivePolicy,
    seed: &Seed,
    link: Option<(&Url, u32)>,
) -> (BehaviorOptions, BehaviorApplied) {
    let dwell = still_dwell(policy.min_dwell.get(), seed);
    let (mode, entry) = match link {
        // A click is the hand's: the one way of reaching a page that
        // sends input at this level.
        Some((from, max_backs)) => (BehaviorMode::Human, Some(entry_from(from, max_backs))),
        None => (BehaviorMode::Still, None),
    };
    let options = BehaviorOptions {
        dwell: Some(DwellMode::Fixed),
        entry,
        mode: Some(mode),
        patience_ms: None,
        scroll_depth: None,
        seed: Some(seed.to_string()),
        wander: Some(false),
        // A still visit answers no consent dialog: it is not reading the
        // page (F89).
        consent: None,
    };
    let applied = BehaviorApplied {
        from_request: false,
        request_ignored: false,
        scroll_depth: None,
        dwell: Some(dwell),
        patience: None,
        seed: *seed,
    };
    (options, applied)
}

/// The dwell of one attempt when a request names its median: drawn from
/// the attempt's seed as a log-normal around that median (its 95th
/// percentile at twice the median), never below `floor` and never the
/// same twice. A draw below the floor is drawn again, not raised to it:
/// a pile of pages left after exactly the floor would be a signature of
/// its own.
pub fn draw_dwell(median: Duration, floor: Duration, seed: &Seed) -> Duration {
    let cap = MAX_FIXED_DWELL.as_secs_f64() * 1000.0;
    let floor_ms = (floor.as_secs_f64() * 1000.0).min(cap / 2.0);
    let median_ms = (median.as_secs_f64() * 1000.0)
        .max(floor_ms)
        .max(1.0)
        .min(cap / 2.0);
    let shape = Lognormal {
        median: median_ms,
        p95: 2.0 * median_ms,
        min: None,
        max: Some(cap),
    };
    let mut rng = seed.child("dwell").rng();
    // At least half of the draws are above the floor.
    for _ in 0..64 {
        let value = shape.sample(&mut rng);
        if value >= floor_ms {
            return Duration::from_secs_f64(value / 1000.0);
        }
    }
    floor
}

/// The behavior of a browser on a page (spec §10.4), as the sidecar is
/// asked for it and as the result reports it.
///
/// Without a request's wish it is the domain policy's: the persona's own
/// human dwell ([`navigation_for`] draws it above the policy's floor), a
/// scroll depth drawn from the attempt's seed inside the configured range,
/// a wandering pointer, and the policy's entry. A wish changes the scroll
/// depth, the dwell ([`draw_dwell`]) and the entry, unless the policy
/// locks behavior. The pointer wanders either way.
///
/// How long the scrolling goes on at most is nobody's wish: a patience
/// drawn for this attempt from its seed (`browser.patience`), at the pace
/// of the persona (`pace`, [`pacing_factor`]). No request and no policy
/// bounds a visit by a time that is the same for every page.
pub fn behavior_for(
    policy: &EffectivePolicy,
    browser: &BrowserConfig,
    seed: &Seed,
    pace: f64,
    wish: Option<&BehaviorWish>,
) -> (BehaviorOptions, BehaviorApplied) {
    let asked = wish.filter(|wish| !wish.is_empty());
    let wish = asked.filter(|_| !policy.behavior_locked);
    let scroll_depth = match wish.and_then(|wish| wish.scroll_depth) {
        Some(depth) if depth <= 0.0 => None,
        Some(depth) => Some(depth.min(1.0)),
        None => Some(
            seed.child("scroll-depth")
                .rng()
                .uniform(browser.scroll_depth.min, browser.scroll_depth.max),
        ),
    };
    let dwell = wish
        .and_then(|wish| wish.dwell)
        .map(|median| draw_dwell(median, policy.min_dwell.get(), seed));
    let patience = browser.patience.draw(pace, seed);
    let options = BehaviorOptions {
        dwell: Some(if dwell.is_some() {
            DwellMode::Fixed
        } else {
            DwellMode::Human
        }),
        entry: None,
        mode: Some(BehaviorMode::Human),
        patience_ms: u64::try_from(patience.as_millis()).ok(),
        scroll_depth,
        seed: Some(seed.to_string()),
        wander: Some(true),
        consent: None,
    };
    let applied = BehaviorApplied {
        from_request: wish.is_some(),
        request_ignored: asked.is_some() && wish.is_none(),
        scroll_depth,
        dwell,
        patience: Some(patience),
        seed: *seed,
    };
    (options, applied)
}

/// What a human visit is asked to answer a consent dialog (spec §10.4,
/// F89, D56): the answers the policies name, site by site, as the dialog is
/// the site's that shows it and only the sidecar sees where a visit ends
/// (F313), with the recognisers of `consent-dialogs.yaml`. `None` where
/// every site is left or the file recognises nothing, and the sidecar then
/// looks for no dialog.
pub fn consent_options(
    dialogs: &ConsentDialogs,
    consents: &SiteConsents,
) -> Option<ConsentOptions> {
    let setting = |policy: ConsentPolicy| match policy {
        ConsentPolicy::Reject => ConsentSetting::Reject,
        ConsentPolicy::Accept => ConsentSetting::Accept,
        ConsentPolicy::Leave => ConsentSetting::Leave,
    };
    if dialogs.is_empty() || !consents.any_answered() {
        return None;
    }
    Some(ConsentOptions {
        answer: setting(consents.elsewhere),
        sites: consents
            .sites
            .iter()
            .map(|(domain, answer)| ConsentSite {
                domain: domain.clone(),
                answer: setting(*answer),
            })
            .collect(),
        look_ms: Some(dialogs.look_ms()),
        platforms: dialogs
            .platforms
            .iter()
            .map(|platform| ConsentPlatform {
                id: platform.id.clone(),
                marker: platform.marker.clone(),
                shadow_host: platform.shadow_host.clone(),
                dialog: platform.dialog.clone(),
                reject: platform.reject.clone(),
                accept: platform.accept.clone(),
                settings: platform.settings.clone(),
                panel: platform.panel.clone(),
                panel_reject: platform.panel_reject.clone(),
                panel_save: platform.panel_save.clone(),
                choices: platform.choices.clone(),
            })
            .collect(),
        text: dialogs.text.as_ref().map(|text| ConsentText {
            container: text.container.clone(),
            reject: text.reject.clone(),
            accept: text.accept.clone(),
            settings: text.settings.clone(),
            panel_reject: text.panel_reject.clone(),
            save: text.save.clone(),
        }),
    })
}

/// The platform label of `kage_consent_dialogs_total` for a page (F89):
/// the name a browser reports only when the navigation asked about it, so
/// a sidecar cannot grow the series; `none` when no dialog showed.
fn consent_platform<'a>(asked: &ConsentOptions, reported: Option<&'a str>) -> &'a str {
    match reported {
        None => "none",
        Some(name)
            if name == CONSENT_TEXT_ID
                || asked.platforms.iter().any(|platform| platform.id == name) =>
        {
            name
        }
        Some(_) => "other",
    }
}

/// Counts what came of a page's look for a consent dialog, where the
/// navigation asked for one and the browser said.
fn note_consent(engine: &'static str, request: &NavigateRequest, page: &PageResult) {
    let asked = request
        .behavior
        .as_ref()
        .and_then(|behavior| behavior.consent.as_ref());
    note_consent_asked(engine, asked, page);
}

/// Counts what came of the consent dialog of a page whose navigation asked
/// `asked` (a warm-up visit's too).
pub(crate) fn note_consent_asked(
    engine: &'static str,
    asked: Option<&ConsentOptions>,
    page: &PageResult,
) {
    let reported = page
        .behavior
        .as_ref()
        .and_then(|behavior| behavior.consent.as_ref());
    if let (Some(asked), Some(reported)) = (asked, reported) {
        crate::metrics::consent(
            engine,
            consent_platform(asked, reported.platform.as_deref()),
            reported.outcome.as_str(),
            match reported.layer {
                None => "none",
                Some(1) => "1",
                Some(_) => "2",
            },
        );
    }
}

/// The entry of a navigation that arrives from a page the persona has been
/// reading (`from`): the link there is clicked, on the open page or after
/// going back to it, at most `max_backs` entries; when the tab does not
/// hold the page or the page does not hold the link, the address is typed.
fn entry_from(from: &Url, max_backs: u32) -> Entry {
    Entry {
        from_url: from.to_string(),
        max_backs: u64::from(max_backs),
    }
}

/// How long looking up the names of one page, or of all the pages of one
/// flow, may take together: the persona is held meanwhile, and a page can
/// send its tab to any number of names whose servers never answer.
const NAMES_WITHIN: Duration = Duration::from_secs(10);

/// How many of those names are looked up at the same time.
const NAMES_AT_ONCE: usize = 8;

/// What the guard says of the addresses of every name in `hops`, each looked
/// up once, [`NAMES_AT_ONCE`] at a time and all of them `within` a time. The
/// names of what answered come first, so that names nothing answered at take
/// no time from them. A name that was not looked up in that time is not in
/// the answer: nothing is known of it.
async fn judged_names(
    resolver: &Arc<dyn HopResolver>,
    hops: &[(usize, Url, bool)],
    security: &SsrfPolicy,
    within: Duration,
) -> HashMap<String, Result<(), SsrfDenial>> {
    let until = tokio::time::Instant::now() + within;
    let (silent, answered): (Vec<_>, Vec<_>) = hops.iter().partition(|(_, _, silent)| *silent);
    let mut known = HashSet::new();
    let mut waiting = answered
        .into_iter()
        .chain(silent)
        .filter_map(|(_, url, _)| {
            let target = check_url(url, security).ok()?;
            let name = target.name()?.to_owned();
            known.insert(name.clone()).then_some((name, target))
        });
    let mut judged = HashMap::new();
    let mut looking = JoinSet::new();
    loop {
        while looking.len() < NAMES_AT_ONCE
            && let Some((name, target)) = waiting.next()
        {
            let resolver = Arc::clone(resolver);
            let lookup = async move {
                let verdict = kage_http::check_target_addresses(resolver.as_ref(), &target).await;
                (name, verdict)
            };
            looking.spawn(lookup.in_current_span());
        }
        match tokio::time::timeout_at(until, looking.join_next()).await {
            Ok(Some(Ok((name, verdict)))) => {
                judged.insert(name, verdict);
            }
            Ok(Some(Err(error))) => tracing::warn!(%error, "the lookup of a name broke off"),
            // What still runs is dropped with the set.
            Ok(None) | Err(_) => return judged,
        }
    }
}

/// How a page the browser returned was reached, as its entry reports it.
fn reached_of(page: &PageResult) -> Reached {
    let entry = page
        .behavior
        .as_ref()
        .and_then(|behavior| behavior.entry.as_ref());
    match entry {
        Some(entry) if entry.outcome == EntryOutcome::Arrived => Reached::Link {
            backs: Some(
                entry
                    .backs
                    .and_then(|backs| u32::try_from(backs).ok())
                    .unwrap_or(0),
            ),
        },
        _ => Reached::Typed,
    }
}

/// The navigation of one browser attempt, and the behavior it asks for.
///
/// `timeout_ms` is what the attempt has to reach its page; how long it
/// stays there is the patience and the dwell of [`behavior_for`]. A dwell
/// nobody asked for is the persona's own, drawn here around its habit and
/// above the policy's `min_dwell` ([`dwell::draw`]): the sidecar's human
/// dwell knows no floor, and 19 of the first field round's 439 were
/// shorter than the policy's two seconds (follow-up F59). An attempt with
/// an [`Arrival::Link`] clicks its way there.
pub fn navigation_for(
    job: &AttemptJob,
    browser: &BrowserConfig,
) -> (NavigateRequest, BehaviorApplied) {
    let link = match &job.arrival {
        Some(Arrival::Link { from, max_backs }) => Some((from, *max_backs)),
        Some(Arrival::Typed) | None => None,
    };
    let (mut behavior, applied) = if job.level == Level::Fast {
        still_behavior(&job.policy, &job.seed, link)
    } else {
        let (mut behavior, applied) = behavior_for(
            &job.policy,
            browser,
            &job.seed,
            pacing_factor(&job.persona.seed),
            job.behavior.as_ref(),
        );
        behavior.entry = link.map(|(from, max_backs)| entry_from(from, max_backs));
        behavior.consent.clone_from(&job.consent);
        (behavior, applied)
    };
    let stays = applied.dwell.unwrap_or_else(|| {
        behavior.dwell = Some(DwellMode::Fixed);
        dwell::draw(&job.persona.seed, job.policy.min_dwell.get(), &job.seed)
    });
    let judged = handed_over(job);
    let request = NavigateRequest {
        artifact_prefix: None,
        behavior: Some(behavior),
        capture: CaptureOptions {
            // The classifier reads the document, whatever the caller wants.
            dom: true,
            // But a file only where the caller asked for a body: the persona
            // waits for no archive nobody reads (F225).
            file: job
                .capture
                .file
                .or((!job.capture.dom && !job.capture.raw).then_some(false)),
            ..job.capture.clone()
        },
        challenge_wait_ms: Some(browser.challenge_wait_ms),
        dwell_ms: u64::try_from(stays.as_millis()).ok(),
        max_body_bytes: judged,
        // Nothing judges the bytes of a file: the browser saves no more of it
        // than is kept (F225).
        max_file_bytes: job.max_body_bytes.filter(|kept| Some(*kept) != judged),
        tab: job.tab.clone(),
        timeout_ms: u64::try_from(job.timeout.as_millis()).ok(),
        url: job.url.to_string(),
        wait: job.wait.clone(),
    };
    (request, applied)
}

/// The flow of one browser attempt as the sidecar is asked for it, and the
/// behavior it asks for. The sidecar paces the flow like a person: the
/// persona's own dwell after every page it arrives at, or one around the
/// median a request names, never below the policy's `min_dwell`; a policy
/// that locks behavior ignores the request. The page the flow ends on is
/// always captured with its document, which the classifier reads.
pub fn flow_for(
    job: &AttemptJob,
    plan: &FlowPlan,
    browser: &BrowserConfig,
) -> (FlowRequest, BehaviorApplied) {
    let asked = job.behavior.as_ref().filter(|wish| !wish.is_empty());
    let wish = asked.filter(|_| !job.policy.behavior_locked);
    let millis = |duration: Duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
    let floor = job.policy.min_dwell.get();
    let dwell = wish
        .and_then(|wish| wish.dwell)
        .map(|median| median.max(floor));
    // At level 2 a flow dwells the policy's own time drawn upward: a median
    // of one and a half times `min_dwell` and, by the sidecar's draw, a
    // 95th percentile of three times it, never below it (spec §25).
    let still = (job.level == Level::Fast).then(|| floor.mul_f64(1.5));
    let paced = dwell.or(still);
    let request = FlowRequest {
        actions: plan.actions.clone(),
        behavior: Some(FlowBehavior {
            pace: Some(FlowPace {
                dwell_ms: paced.map(millis),
                min_dwell_ms: Some(millis(floor)),
                // At level 2 the hand rests while it dwells.
                wander: (job.level == Level::Fast).then_some(false),
            }),
            seed: Some(job.seed.to_string()),
            typos: Some(plan.typos),
        }),
        capture: CaptureOptions {
            dom: true,
            ..job.capture.clone()
        },
        timeout_ms: Some(millis(job.timeout)),
        max_body_bytes: handed_over(job),
    };
    // A flow scrolls where its steps say; the entry is a typed navigation.
    let _ = browser;
    let applied = BehaviorApplied {
        from_request: dwell.is_some(),
        request_ignored: asked.is_some() && wish.is_none(),
        scroll_depth: None,
        dwell: paced,
        patience: None,
        seed: job.seed,
    };
    (request, applied)
}

/// How much of its bodies a browser attempt asks the sidecar for: what is
/// to be judged of the document, which [`keep_only`] cuts to what is kept.
///
/// It is what is kept, and the verdict that of the first part, where the
/// attempt captures the body as the site sent it (the sidecar's own cut of
/// one cannot be made again here: it is written without its byte order
/// mark), and where a step of a flow captures a page (the pages of a flow
/// come in one answer of bounded size, and a step's is judged later). A file
/// the browser saves has the limit of what is kept, always
/// ([`navigation_for`]).
pub fn handed_over(job: &AttemptJob) -> Option<u64> {
    let captures = |action: &FlowAction| matches!(action, FlowAction::Extract { .. });
    let as_kept = job.capture.raw
        || job
            .flow
            .as_ref()
            .is_some_and(|flow| flow.actions.iter().any(captures));
    job.judged_bytes
        .filter(|_| !as_kept)
        .max(job.max_body_bytes)
}

/// Cuts the document of a page to at most `most` bytes, never inside a
/// character: what the sidecar gives when it is asked for no more (its
/// `truncateText`). Lets go of the rest.
fn keep_only(page: &mut PageResult, most: Option<u64>) {
    let most = most.map_or(usize::MAX, |most| {
        usize::try_from(most).unwrap_or(usize::MAX)
    });
    if let Some(document) = page
        .dom_html
        .as_mut()
        .filter(|document| document.len() > most)
    {
        document.truncate(document.floor_char_boundary(most));
        document.shrink_to_fit();
        page.dom_truncated = true;
    }
}

/// What a navigation waits for when the request does not say: the load
/// event.
pub const fn default_wait() -> Wait {
    Wait {
        extra_ms: None,
        selector: None,
        until: WaitUntil::Load,
    }
}

/// What a navigation captures when the request does not say: the document.
pub const fn default_capture() -> CaptureOptions {
    CaptureOptions {
        file: None,
        console: false,
        dom: true,
        links: None,
        pdf: None,
        raw: false,
        screenshot: None,
        xhr: None,
    }
}

/// The origin of a URL as the handoff takes it.
fn origin_of(url: &Url) -> Option<String> {
    let host = url.host_str()?;
    Some(match url.port() {
        Some(port) => format!("{}://{host}:{port}", url.scheme()),
        None => format!("{}://{host}", url.scheme()),
    })
}

fn timing_of(page: &PageResult) -> Timing {
    Timing {
        dns_ms: None,
        connect_ms: None,
        tls_ms: None,
        ttfb_ms: page.timing.ttfb_ms,
        dom_content_loaded_ms: page.timing.dom_content_loaded_ms,
        load_ms: page.timing.load_ms,
        total_ms: page.timing.total_ms,
    }
}

/// The host of a URL, lower case.
fn host_of(url: &Url) -> Option<String> {
    url.host_str().map(str::to_ascii_lowercase)
}

/// The address that gave a page result's answer: where its last redirect
/// pointed, else the URL asked for. Not what the tab shows, which an answer
/// with no content leaves on the page before (crawl-02).
fn answered_at(page: &PageResult) -> String {
    page.redirects
        .last()
        .and_then(|hop| {
            let from = Url::parse(&hop.url).ok()?;
            from.join(hop.location.as_deref()?).ok()
        })
        .map_or_else(|| page.url.clone(), |to| to.to_string())
}

/// The hosts of every address a page result names: the URL asked for, the
/// redirect hops with where each pointed, where the page ended, and where
/// its tab was sent that never answered.
fn hosts_of(page: &PageResult) -> Vec<String> {
    let mut urls: Vec<Url> = Vec::new();
    urls.extend(Url::parse(&page.url).ok());
    for hop in &page.redirects {
        let Ok(from) = Url::parse(&hop.url) else {
            continue;
        };
        urls.extend(hop.location.as_deref().and_then(|to| from.join(to).ok()));
        urls.push(from);
    }
    urls.extend(Url::parse(&page.final_url).ok());
    urls.extend(ssrf::document_hops(page).into_iter().map(|(_, url)| url));
    urls.extend(ssrf::unanswered_hop(page).map(|(_, url)| url));
    urls.iter().filter_map(host_of).collect()
}

/// What an attempt comes to whose address the forwarder refused by the
/// SSRF guard (F102): the guard's outcome, `ssrf_denied`, never retried,
/// and nothing of it kept, whatever the client made of the refusal (a
/// browser shows a failed connection; a plain client fails to connect).
fn denied_by_forwarder(denial: &Denial) -> AttemptOutput {
    tracing::info!(
        host = %denial.host,
        reason = %denial.reason,
        "the forwarder refused the address of an attempt by the SSRF guard"
    );
    let mut output =
        AttemptOutput::failed(Outcome::SsrfDenied, "ssrf_denied", Courtesy::NotTheSite);
    output
        .classification
        .evidence
        .push(format!("refused:{} ({})", denial.host, denial.reason));
    output
}

/// The reason of a fetch that a redirect led to an address a `deny` pattern
/// of its crawl names (F53).
pub const REDIRECT_DENIED: &str = "redirect_denied";

/// The reason of a fetch whose client (level 1) stopped at a redirect to a
/// site whose scout the persona is, which reads none of the site's pages
/// (D64): another persona makes it, unless it is a `POST`.
pub const REDIRECT_SCOUT: &str = "redirect_scout";

/// What the classifier sees of the answer that did not let a page's script
/// go on: no document, since the browser reads none of it.
fn observed_refusal(answer: &Refusal) -> Observation {
    Observation {
        render: Render::Http,
        status: answer.status,
        url: answer.url.to_string(),
        headers: answer.headers.clone(),
        cookies: cookies_set(&answer.headers),
        body: String::new(),
        document: false,
        truncated: false,
        browser: None,
    }
}

/// What an attempt comes to whose script the site did not let go on
/// (F32). A rate limit, a challenge or a server that is failing is what it
/// would be as the answer to the request itself, so that the persona and the
/// site are treated the same. A bare 403 is how many servers say that they do
/// not take requests from the page's origin: with nothing that names a
/// vendor it is the refusal, as every other answer is.
fn refused_script(output: AttemptOutput, answer: Refusal, judged: Classification) -> AttemptOutput {
    let bare = judged.block.as_ref().is_none_or(|block| {
        judged.outcome == Outcome::Forbidden && block.vendor.as_str() == "generic"
    });
    let output = AttemptOutput {
        status: Some(answer.status),
        final_url: Some(answer.url.to_string()),
        headers: answer.headers,
        // The last address asked for is the one that refused.
        redirects: output
            .asked
            .iter()
            .rev()
            .skip(1)
            .rev()
            .map(Url::to_string)
            .collect(),
        ..output
    };
    if bare {
        return output;
    }
    AttemptOutput {
        courtesy: courtesy_of(judged.outcome, output.status),
        classification: judged,
        reason: None,
        ..output
    }
}

/// Why an attempt ended whose chain was longer than `http.max_redirects`.
pub(crate) const TOO_MANY_REDIRECTS: &str = "too_many_redirects";

/// What an attempt comes to whose chain was longer than
/// `http.max_redirects`: the site answered with nothing that can be used,
/// `provider_error`, `too_many_redirects`, not retried. One outcome at
/// every level (F181, QA round two's ssrf-07): a long chain of hops the
/// guard allows is no target it refuses.
fn too_many_redirects() -> AttemptOutput {
    AttemptOutput::failed(
        Outcome::ProviderError,
        TOO_MANY_REDIRECTS,
        Courtesy::Answered,
    )
    .finally()
}

/// What a browser attempt comes to whose chain, or a flow's page, reached a
/// hop the SSRF guard refuses (spec §19): `ssrf_denied` at the hop, never
/// retried, and nothing the browser captured kept. A chain the check cut
/// for its length is the http path's `too_many_redirects`, with nothing
/// captured kept and no final URL, as there (F181).
fn denied_hop(
    denied: DeniedHop,
    mut page: Box<PageResult>,
    behavior: BehaviorApplied,
) -> AttemptOutput {
    ssrf::drop_captures(&mut page);
    let too_long = matches!(denied.reason, SsrfDenial::TooManyRedirects(_));
    let mut output = if too_long {
        too_many_redirects()
    } else {
        AttemptOutput::failed(Outcome::SsrfDenied, "ssrf_denied", Courtesy::NotTheSite)
    };
    output.classification.evidence.push(denied.evidence());
    output.final_url = (!too_long).then_some(denied.url);
    output.timing = timing_of(&page);
    output.page = Some(page);
    output.behavior = Some(behavior);
    output
}

/// Whether an attempt ended on a navigation that found no answer: its time
/// ran out, or no server answered (a refused or broken connection). An
/// attempt that ended on the shown page's own answer (a 5xx) did not.
pub(crate) fn found_no_answer(outcome: Outcome, reason: Option<&str>) -> bool {
    outcome == Outcome::Timeout || matches!(reason, Some("navigation_failed" | "connection_failed"))
}

/// The hops of a page whose names `security.resolve_on_host` judges by their
/// addresses: `chain`, the page's own, the documents its tab asked for
/// (F53), and the address it was sent to that never answered (the fourth
/// review of #112). With each, whether nothing answered there.
fn hops_with_unanswered(chain: Vec<(usize, Url)>, page: &PageResult) -> Vec<(usize, Url, bool)> {
    let silent = ssrf::unanswered_addresses(page);
    chain
        .into_iter()
        .chain(ssrf::document_hops(page))
        .chain(ssrf::unanswered_hop(page))
        .map(|(hop, url)| {
            let unanswered = silent.iter().any(|silent| same_page(silent, &url));
            (hop, url, unanswered)
        })
        .collect()
}

/// The hosts of a page's addresses that never answered and at which nothing
/// else of it did: a name of theirs without an address is a site that does
/// not answer, not the guard's refusal (F53).
fn silent_hosts_of(page: &PageResult) -> Vec<String> {
    let hops = hops_with_unanswered(ssrf::capture_hops(page), page);
    let hosts = |unanswered: bool| {
        let of = hops
            .iter()
            .filter(move |(_, _, silent)| *silent == unanswered);
        of.filter_map(|(_, url, _)| host_of(url))
            .collect::<Vec<_>>()
    };
    let answered = hosts(false);
    let mut silent = hosts(true);
    silent.retain(|host| !answered.contains(host));
    silent
}

/// The hosts a flow went to, its `goto` steps' included, and those of them
/// where nothing answered ([`silent_hosts_of`]): never one a `goto` names,
/// which is the caller's own address and not where a page led.
fn flow_hosts(
    plan: &FlowPlan,
    steps: &[FlowStep],
    page: &PageResult,
) -> (Vec<String>, Vec<String>) {
    let mut hosts = hosts_of(page);
    let mut silent = silent_hosts_of(page);
    for seen in steps.iter().filter_map(|step| step.capture.as_deref()) {
        hosts.extend(hosts_of(seen));
        silent.extend(silent_hosts_of(seen));
    }
    for action in &plan.actions {
        if let FlowAction::Goto { url, .. } = action {
            let asked = Url::parse(url).ok().as_ref().and_then(host_of);
            silent.retain(|host| Some(host) != asked.as_ref());
            hosts.extend(asked);
        }
    }
    (hosts, silent)
}

/// The hops of every page a flow captured and of the page it ended on.
fn flow_hops(steps: &[FlowStep], page: &PageResult) -> Vec<(usize, Url, bool)> {
    steps
        .iter()
        .filter_map(|step| step.capture.as_deref())
        .chain(std::iter::once(page))
        .flat_map(|page| hops_with_unanswered(ssrf::capture_hops(page), page))
        .collect()
}

/// The attempt executor over the real paths.
pub struct PathExecutor {
    manager: Arc<PersonaManager>,
    verdicts: Arc<Verdicts>,
    browser: BrowserConfig,
    security: SsrfPolicy,
    max_redirects: usize,
    meter: Option<Arc<Meter>>,
    /// The last page each persona fetched from each domain over the http
    /// path, and when: the `Referer` of its next one.
    last_pages: Mutex<LastPages>,
    /// The forwarder's endpoints of plain clients; `None` makes no plain
    /// attempt.
    plain: Option<ForwarderEgress>,
    /// What a plain client says unless its caller names another.
    plain_user_agent: String,
    /// What the forwarder refused by the SSRF guard, per caller (F102).
    denials: Option<Arc<Denials>>,
    /// The marks of flows this process did not let act that may still be
    /// there, the oldest first.
    left_marks: Mutex<Vec<(RequestId, Timestamp)>>,
}

/// How many marks of flows that were not let act are remembered. One that is
/// forgotten only ends a flow that could have been run again.
const LEFT_MARKS: usize = 256;

/// The last page of each persona on each domain, and when it was fetched.
type LastPages = HashMap<(PersonaId, String), (Url, Timestamp)>;

impl fmt::Debug for PathExecutor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PathExecutor")
            .field("browser", &self.browser)
            .field("security", &self.security)
            .finish_non_exhaustive()
    }
}

/// The reason of an attempt that failed at its proxy.
const PROXY_FAILED: &str = "proxy_failed";

/// The reason of an attempt whose target the proxy would not carry: it
/// refused the tunnel (F189).
pub(crate) const PROXY_REFUSED: &str = "proxy_refused";

/// An attempt that got no answer from the site and counts as the site's
/// failure (a server error, a timeout) while the forwarder could not relay
/// its connection (`unrelayed`) is the proxy's failure: `provider_error`,
/// `proxy_failed`, nothing against the site (F108). Anything else is as it
/// was.
fn blame_the_proxy(mut output: AttemptOutput, unrelayed: bool) -> AttemptOutput {
    if !unrelayed || output.status.is_some() || output.courtesy != Courtesy::ServerError {
        return output;
    }
    let mut evidence = std::mem::take(&mut output.classification.evidence);
    if let Some(reason) = &output.reason {
        evidence.push(format!("site_saw_nothing:{reason}"));
    }
    output.classification = unanswered(Outcome::ProviderError, PROXY_FAILED);
    output.classification.evidence.extend(evidence);
    output.courtesy = Courtesy::NotTheSite;
    output.reason = Some(PROXY_FAILED.to_owned());
    output
}

/// The evidence of an attempt whose time was up while its proxy had taken
/// the connection and said nothing (F569).
const PROXY_UNANSWERED: &str = "proxy_unanswered";

/// An attempt whose time was up before its proxy had said a word (F569).
/// Where the proxy had not even taken the connection (`NotReached`), the
/// attempt is the proxy's ([`blame_the_proxy`]). Where it had, nobody can
/// tell yet: a proxy answers a tunnel, and a plain `http://` request, only
/// once the site has answered it, so a silent site looks the same. The
/// attempt stays the `timeout` it is, since a failed proxy sets its persona
/// aside for minutes, and carries [`PROXY_UNANSWERED`], for which the pool
/// is told: the probe says whether it was the proxy. Anything else is as it
/// was.
fn time_ran_out(mut output: AttemptOutput, silence: Option<ProxySilence>) -> AttemptOutput {
    if output.outcome() != Outcome::Timeout || output.status.is_some() {
        return output;
    }
    match silence {
        None => {}
        Some(ProxySilence::NotReached) => return blame_the_proxy(output, true),
        Some(ProxySilence::Unanswered) => {
            let evidence = &mut output.classification.evidence;
            evidence.push(PROXY_UNANSWERED.to_owned());
        }
    }
    output
}

/// An attempt that got no answer from the site while the proxy refused a
/// tunnel of it to one of its own targets with a `4xx` (`refused`) ended
/// at that refusal: `provider_error`, `proxy_refused`, never retried,
/// nothing against the site and nothing against the proxy, which works and
/// only will not carry the target, as no proxy of its provider will (F189). The browser names such a refusal a failed proxy
/// (`proxy_failed`), or a failed navigation; anything that has the site's
/// answer is as it was.
fn blame_the_refusal(mut output: AttemptOutput, refused: Option<u16>) -> AttemptOutput {
    let Some(status) = refused else {
        return output;
    };
    let unanswered_by_the_site =
        output.courtesy == Courtesy::ServerError || output.reason.as_deref() == Some(PROXY_FAILED);
    if output.status.is_some() || !unanswered_by_the_site {
        return output;
    }
    let mut evidence = std::mem::take(&mut output.classification.evidence);
    if let Some(reason) = &output.reason {
        evidence.push(format!("site_saw_nothing:{reason}"));
    }
    output.classification = unanswered(Outcome::ProviderError, PROXY_REFUSED);
    output
        .classification
        .evidence
        .push(format!("proxy_refused_tunnel:{status}"));
    output.classification.evidence.extend(evidence);
    output.courtesy = Courtesy::NotTheSite;
    output.reason = Some(PROXY_REFUSED.to_owned());
    // The provider refuses the target for every proxy of its alike.
    output.finally()
}

/// Why an attempt's failed proxy was the site's ([`blame_the_site`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AtTheSite {
    /// A tunnel to one of the attempt's own targets was open: what ended
    /// the page came through it from the site (F170).
    TunnelOpened,
    /// The proxy answered a tunnel to one of them with a `5xx`: its exit
    /// could not reach the target (spec §8.3, F108; QA round four's
    /// guard-03).
    TargetUnreached,
}

impl AtTheSite {
    /// The evidence the attempt carries for it.
    const fn as_str(self) -> &'static str {
        match self {
            Self::TunnelOpened => "tunnel_opened",
            Self::TargetUnreached => "target_unreached",
        }
    }
}

/// An attempt its client reported as a failed proxy (`proxy_failed`), with
/// no answer of the site's, while the forwarder noted no failure or refusal
/// of the proxy, ended at the site when `at_the_site` says why: a tunnel of
/// it to one of its own targets was open (opened while it ran, or kept open
/// from an earlier page, as a browser keeps it), so the proxy did its part
/// and what ended the page came through the tunnel from the site; or the
/// proxy answered a tunnel to one of them with a `5xx`, so its exit could
/// not reach the target, which the browser and the http client both name a
/// failed tunnel (guard-03). Firefox names a site's own `407` inside TLS a
/// proxy error (QA round two's tls-03), and a connection the site broke off
/// is a failed connection to the client (F170). It is the site's failure:
/// `navigation_failed` for a browser's page, as Chrome names the same page,
/// `connection_failed` on the http path, a server error's courtesy; the
/// pool is not told. Anything else is as it was.
fn blame_the_site(mut output: AttemptOutput, at_the_site: Option<AtTheSite>) -> AttemptOutput {
    let Some(at_the_site) = at_the_site else {
        return output;
    };
    if output.status.is_some() || output.reason.as_deref() != Some(PROXY_FAILED) {
        return output;
    }
    let reason = if output.page.is_some() {
        "navigation_failed"
    } else {
        "connection_failed"
    };
    let retryable = output.classification.retryable;
    let mut evidence = std::mem::take(&mut output.classification.evidence);
    evidence.push(format!("{}:{PROXY_FAILED}", at_the_site.as_str()));
    output.classification = unanswered(Outcome::ProviderError, reason);
    output.classification.evidence.extend(evidence);
    output.classification.retryable = retryable;
    output.courtesy = Courtesy::ServerError;
    output.reason = Some(reason.to_owned());
    output
}

/// The reason of an attempt that Kage's own forwarder refused: it did not
/// take the credential the client presented for the attempt's own page
/// (F211).
const FORWARDER_REFUSED: &str = "forwarder_refused";

/// The reason of an attempt whose persona may send nothing any more: it was
/// gone before the attempt asked for anything, or it went, or began to cool,
/// while the attempt ran and Kage's own forwarder refused it a connection
/// (F674).
const PERSONA_GONE: &str = "persona_gone";

/// An attempt that got no answer from the site (a server error's courtesy,
/// or a failed proxy as the client names it) while Kage's own forwarder
/// refused its caller a connection to one of its own targets ended at that
/// refusal: `provider_error` with `reason` ([`FORWARDER_REFUSED`] for a
/// credential, F211; [`PERSONA_GONE`] for the persona, F674;
/// [`STORE_UNAVAILABLE`] where the database did not say its route), retried,
/// nothing against the site and nothing against the proxy, which was never
/// asked. Anything that has the site's answer is as it was.
fn blame_the_forwarder(mut output: AttemptOutput, reason: &str) -> AttemptOutput {
    let unanswered_by_the_site =
        output.courtesy == Courtesy::ServerError || output.reason.as_deref() == Some(PROXY_FAILED);
    if output.status.is_some() || !unanswered_by_the_site {
        return output;
    }
    let mut evidence = std::mem::take(&mut output.classification.evidence);
    if let Some(reason) = &output.reason {
        evidence.push(format!("site_saw_nothing:{reason}"));
    }
    output.classification = unanswered(Outcome::ProviderError, reason);
    output.classification.evidence.extend(evidence);
    output.courtesy = Courtesy::NotTheSite;
    output.reason = Some(reason.to_owned());
    output
}

/// [`blame_the_forwarder`] for a connection that got no route because the
/// database did not answer: [`STORE_UNAVAILABLE`], as where the attempt's own
/// look at it fails. A client that had followed a redirect by then stopped at
/// the address it got no route to ([`AttemptOutput::stopped_at_hop`]).
fn blame_the_store(output: AttemptOutput) -> AttemptOutput {
    let mut output = blame_the_forwarder(output, STORE_UNAVAILABLE);
    if output.reason.as_deref() == Some(STORE_UNAVAILABLE)
        && output.asked.len() > 1
        && let Some(hop) = output.asked.pop()
    {
        output.final_url = Some(hop.to_string());
        output.redirects = output.asked.iter().map(Url::to_string).collect();
    }
    output
}

/// The hosts and ports an attempt asked for itself: its page, the
/// redirects it followed, where it ended and, for a failed attempt of the
/// http path, every address its client sent a request to (the hop it
/// failed on included). A third party's host the page
/// loaded something from is none of them.
/// Each as the forwarder names it ([`target_of`]).
fn targets_of(url: &Url, output: &AttemptOutput) -> Vec<(String, u16)> {
    let hops = output
        .redirects
        .iter()
        .chain(output.final_url.iter())
        .filter_map(|hop| Url::parse(hop).ok());
    std::iter::once(url.clone())
        .chain(hops)
        .chain(output.asked.iter().cloned())
        .filter_map(|url| target_of(&url))
        .collect()
}

/// The host and port of an address as the forwarder names them: the host in
/// lower case and its normal form, without the one dot it may end with.
fn target_of(url: &Url) -> Option<(String, u16)> {
    let url = kage_core::urlnorm::normal_url(url).ok()?;
    Some((
        url.host_str()?.to_ascii_lowercase(),
        url.port_or_known_default()?,
    ))
}

/// Whose failure an attempt of `caller` for `url` that began at `started`
/// was: the proxy's (`blame_the_proxy`) when the forwarder noted, while it
/// ran, that the proxy failed a connection of `caller` to one of the
/// attempt's own targets (`targets_of`); else the proxy's refusal
/// (`blame_the_refusal`) when it noted that the proxy refused a tunnel of
/// `caller` to one of them; else, when its time was up while the proxy had
/// said nothing, what `time_ran_out` says; else the site's
/// (`blame_the_site`) when the client named a failed proxy although a tunnel
/// of it to one of them was open, or the proxy answered one with a `5xx`
/// (guard-03).
fn whose_failure(
    meter: Option<&Meter>,
    output: AttemptOutput,
    caller: Caller,
    url: &Url,
    started: tokio::time::Instant,
) -> AttemptOutput {
    let Some(meter) = meter else {
        return output;
    };
    let targets = targets_of(url, &output);
    let targets = || targets.iter().map(|(host, port)| (host.as_str(), *port));
    // The attempt's own caller, and the exits its hops to other sites left
    // by (F166): what the forwarder noted under any of them is the
    // attempt's.
    let callers: Vec<Caller> = std::iter::once(caller)
        .chain(output.asked_by.iter().copied())
        .collect();
    if callers
        .iter()
        .any(|caller| meter.credential_refused_since(*caller, targets(), started))
    {
        return blame_the_forwarder(output, FORWARDER_REFUSED);
    }
    if callers
        .iter()
        .any(|caller| meter.persona_gone_since(*caller, targets(), started))
    {
        return blame_the_forwarder(output, PERSONA_GONE);
    }
    if callers
        .iter()
        .any(|caller| meter.store_unavailable_since(*caller, targets(), started))
    {
        return blame_the_store(output);
    }
    if callers
        .iter()
        .any(|caller| meter.unrelayed_since(*caller, targets(), started))
    {
        return blame_the_proxy(output, true);
    }
    let refused = callers
        .iter()
        .find_map(|caller| meter.refused_since(*caller, targets(), started));
    if refused.is_some() {
        return blame_the_refusal(output, refused);
    }
    let silence = callers
        .iter()
        .filter_map(|caller| meter.silent_since(*caller, targets(), started))
        .min_by_key(|silence| *silence == ProxySilence::NotReached);
    let output = time_ran_out(output, silence);
    let relayed = callers
        .iter()
        .any(|caller| meter.relayed_since(*caller, targets(), started));
    let unreached = callers
        .iter()
        .any(|caller| meter.unreached_since(*caller, targets(), started));
    // The 5xx is this attempt's own answer; a tunnel may be one an earlier
    // page kept open. Either way the failure is the site's.
    let at_the_site = if unreached {
        Some(AtTheSite::TargetUnreached)
    } else if relayed {
        Some(AtTheSite::TunnelOpened)
    } else {
        None
    };
    blame_the_site(output, at_the_site)
}

/// Whether an attempt that failed at its proxy asked no site for anything:
/// the tunnel of its first request was kept from its target, as the proxy
/// refused the provider's login (F450), could not be connected to or may not
/// be used (F459). On the http path that is the only request its client made.
/// A browser makes others by itself, and none of them may have got through to
/// whatever site ([`Meter::kept_out_since`]). Any other failure of a proxy
/// does not say so for certain.
fn kept_out(
    meter: Option<&Meter>,
    output: &AttemptOutput,
    (persona, url, render): (PersonaId, &Url, Render),
    started: tokio::time::Instant,
) -> bool {
    let Some(meter) = meter else {
        return false;
    };
    let (client, first) = match (render, output.asked.as_slice()) {
        (Render::Http, [only]) => (Client::Http, only),
        (Render::Http, _) => return false,
        (Render::Browser, _) => (Client::Browser, url),
    };
    let by = (Caller::Persona(persona), client);
    output.reason.as_deref() == Some(PROXY_FAILED)
        && target_of(first)
            .is_some_and(|(host, port)| meter.kept_out_since(by, (&host, port), started))
}

/// The reason of an attempt whose persona's context ran another operation
/// in its sidecar until the attempt gave up waiting: nothing was asked of
/// the site, and the pipeline counts it against nothing (QA round three,
/// flows-01). Also of one that waited in vain for the browser of the persona
/// before its own on the proxy to be closed (F649).
pub const CONTEXT_BUSY: &str = "context_busy";

/// Asks the sidecar for an operation on a context, waited for as long as
/// `wall`. When the context runs another operation (one a cut attempt left,
/// or a server's before it was killed), the persona is still busy: that is
/// waited for, at most `wall`, and the operation asked once more, not taken
/// for a failure of this request (QA round three, flows-01, lock-01). The
/// sidecar refuses a busy context before it does anything, so asking again
/// repeats nothing.
async fn ask_waiting<T, F, Fut>(
    sidecar: &SidecarClient,
    context: uuid::Uuid,
    wall: Duration,
    ask: F,
) -> Result<Result<T, BrowserError>, tokio::time::error::Elapsed>
where
    F: Fn() -> Fut,
    Fut: Future<Output = Result<T, BrowserError>>,
{
    let asked = tokio::time::timeout(wall, ask()).await;
    if matches!(&asked, Ok(Err(error)) if error.is_context_busy())
        && context_free(sidecar, context, wall).await
    {
        return tokio::time::timeout(wall, ask()).await;
    }
    asked
}

/// The reason of an attempt whose persona's context is open in its sidecar
/// with other parameters, by a server that ran before this one (a kill and
/// a restart, a hand-over) and that may still drive it: the persona is
/// still busy, as with [`CONTEXT_BUSY`], and the attempt counts against
/// nothing (QA round three, lock-01).
pub const CONTEXT_CONFLICT: &str = "context_conflict";

/// The reason of an attempt that found every place of its sidecar taken. Kage
/// opens no more browsers than there are places, so others opened them: the
/// server that ran before this one.
pub const CONTEXT_LIMIT: &str = "context_limit";

/// The reason of an attempt whose persona's proxy or cookie jar could not be
/// read because the database could not be reached (a cut, a fenced store):
/// nothing was asked of the site, and the pipeline counts it against
/// nothing, as it counts [`CONTEXT_BUSY`] (review of #98). Also of one whose
/// client stopped at a redirect (level 1) as nobody could say whether the
/// persona is the scout of the site it pointed at: its `final_url` is that
/// address.
pub const STORE_UNAVAILABLE: &str = "store_unavailable";

/// The reason of an attempt whose sidecar speaks another contract than Kage:
/// nothing was asked of it, and nothing left (spec §10.2).
pub const OTHER_CONTRACT: &str = "other_contract";

/// The reason of a script's request (level 1) that its site did not let go
/// to another origin, by the answer to the preflight or by a redirect
/// without permission: a browser goes no further, and the page's script gets
/// an error (F32).
pub const CORS_REFUSED: &str = "cors_refused";

/// The reason of an attempt with a selector that its browser takes for no
/// CSS: no site was asked, and another persona's browser would say the same
/// (F701).
pub const INVALID_SELECTOR: &str = "invalid_selector";

/// How a failure of the persona's own plumbing is named.
fn plumbing(error: &PersonaError) -> (&'static str, bool) {
    match error {
        PersonaError::EgressUnsafe => ("egress_unsafe", false),
        PersonaError::ProxyNotUsable { .. } | PersonaError::ProxyNotFound(_) => {
            ("proxy_not_usable", true)
        }
        PersonaError::Retired(_)
        | PersonaError::NotFound(_)
        | PersonaError::Held {
            held: Held::Cooling,
            ..
        } => (PERSONA_GONE, true),
        PersonaError::Browser(browser) if browser.is_context_conflict() => (CONTEXT_CONFLICT, true),
        PersonaError::Browser(browser) if browser.is_context_busy() => (CONTEXT_BUSY, true),
        // The persona before it on its proxy still reads a page (F649, F674).
        PersonaError::Held {
            held: Held::PersonaBusy,
            ..
        } => (CONTEXT_BUSY, true),
        PersonaError::Browser(browser) if browser.is_at_capacity() => (CONTEXT_LIMIT, true),
        PersonaError::Browser(browser) if browser.is_unreachable() => ("sidecar_unreachable", true),
        // The other engine's sidecar may be of this release.
        PersonaError::Browser(BrowserError::OtherContract { .. }) => (OTHER_CONTRACT, true),
        PersonaError::Browser(BrowserError::AnswerTooLarge {
            operation: "navigate" | "flow",
            ..
        }) => (ANSWER_TOO_LARGE, false),
        PersonaError::Browser(browser) if browser.is_no_selector() => (INVALID_SELECTOR, false),
        PersonaError::Browser(_) => ("sidecar_error", true),
        // The persona's proxy, which both paths read first (F366), or its
        // jar, which its client is not made without.
        PersonaError::Store(store)
        | PersonaError::Pool(PoolError::Store(store))
        | PersonaError::Http(HttpError::Cookies(CookieBackendError::Store(store)))
            if store.is_connection() =>
        {
            (STORE_UNAVAILABLE, true)
        }
        PersonaError::Http(_) => ("http_client", true),
        _ => ("persona_error", true),
    }
}

impl PathExecutor {
    /// An executor over the persona manager's contexts, clients and
    /// handoff. With a `meter` the bytes of an attempt count toward its
    /// domain.
    pub fn new(
        manager: Arc<PersonaManager>,
        verdicts: Arc<Verdicts>,
        config: &Config,
        meter: Option<Arc<Meter>>,
    ) -> Self {
        Self {
            manager,
            verdicts,
            browser: config.browser,
            security: config.ssrf(),
            max_redirects: usize::try_from(config.http.max_redirects).unwrap_or(usize::MAX),
            meter,
            last_pages: Mutex::new(HashMap::new()),
            plain: None,
            plain_user_agent: config.egress.plain_user_agent().to_owned(),
            denials: None,
            left_marks: Mutex::new(Vec::new()),
        }
    }

    /// The same executor reading what the forwarder refused (F102): an
    /// attempt that failed because the forwarder refused the address it
    /// went to by the SSRF guard ends `ssrf_denied`, not as a failed
    /// network.
    #[must_use]
    pub fn with_denials(mut self, denials: Arc<Denials>) -> Self {
        self.denials = Some(denials);
        self
    }

    /// The mark an attempt takes before it leaves.
    fn denials_mark(&self) -> Option<u64> {
        self.denials.as_ref().map(|denials| denials.mark())
    }

    /// The forwarder's refusal, since `mark`, of one of the hosts an
    /// attempt of `caller` went to. One of `silent`, where nothing answered,
    /// is refused for an address it has, not for having none (F53).
    fn refused(
        &self,
        caller: Caller,
        mark: Option<u64>,
        hosts: &[String],
        silent: &[String],
    ) -> Option<Denial> {
        self.denials
            .as_ref()?
            .since_of(caller, mark?, hosts, silent)
    }

    /// The guard's outcome for an attempt of the http path that failed,
    /// when the forwarder refused one of the addresses its client asked for
    /// since `mark` (F102). A failure does not say which hop it was: every
    /// address asked for is judged, the redirect's hops included, and the
    /// result names the last one refused.
    fn refused_hop(
        &self,
        caller: Caller,
        mark: Option<u64>,
        asked: &[Url],
    ) -> Option<AttemptOutput> {
        let hosts: Vec<String> = asked.iter().filter_map(host_of).collect();
        let denial = self.refused(caller, mark, &hosts, &[])?;
        let mut output = denied_by_forwarder(&denial);
        output.final_url = asked
            .iter()
            .rev()
            .find(|url| host_of(url).as_deref() == Some(denial.host.as_str()))
            .map(Url::to_string);
        Some(output)
    }

    /// The after-the-fact address check of a browser's chain under
    /// `security.resolve_on_host` (spec §19, F57): every name of `hops` is
    /// resolved with the http path's own check
    /// ([`kage_http::check_target_addresses`]), and the first with an
    /// address in a denied range, or with none, is the refused hop; one with
    /// none where nothing answered (the third of a hop) is a site that is
    /// not there, and no refusal (F53). The
    /// forwarder refused such a name before a request to it left; this
    /// holds when its lookup and this one disagree, and for a page that
    /// arrived all the same. `None` without the setting: the proxy
    /// resolves.
    async fn denied_by_address(&self, hops: Vec<(usize, Url, bool)>) -> Option<DeniedHop> {
        let resolver = self.manager.http().resolver()?;
        let names = judged_names(resolver, &hops, &self.security, NAMES_WITHIN).await;
        for (hop, url, unanswered) in hops {
            // What the URL check refuses was refused before this.
            let Ok(target) = check_url(&url, &self.security) else {
                continue;
            };
            let Some(name) = target.name() else {
                continue;
            };
            let reason = match names.get(name) {
                Some(Ok(())) => continue,
                Some(Err(reason)) => reason.clone(),
                // Of a site that is not there nothing more is asked.
                None if unanswered => continue,
                None => {
                    // No word on whether the name exists: a slow resolver,
                    // or a page with very many slow names.
                    tracing::warn!(
                        hop,
                        host = name,
                        within_s = NAMES_WITHIN.as_secs(),
                        "the time for looking up the names a browser reached ran out before this one"
                    );
                    SsrfDenial::Unresolved(name.to_owned())
                }
            };
            if unanswered && matches!(reason, SsrfDenial::Unresolved(_)) {
                // Another address of the name may have answered.
                continue;
            }
            tracing::warn!(
                hop,
                origin = sent_origin(url.as_str()),
                reason = reason.loggable(),
                "a browser reached a name the SSRF guard refuses by its addresses"
            );
            return Some(DeniedHop {
                hop,
                url: url.to_string(),
                reason,
            });
        }
        None
    }

    /// The same executor making plain attempts (level 0) through the
    /// forwarder of `egress`.
    #[must_use]
    pub fn with_plain(mut self, egress: ForwarderEgress) -> Self {
        self.plain = Some(egress);
        self
    }

    /// What the answer of the http path came to ([`judge_fetched`]).
    async fn judge(&self, fetched: Fetched, method: &http::Method) -> (Fetched, Classification) {
        let verdicts = Arc::clone(&self.verdicts);
        judge_fetched(fetched, method, move |seen| verdicts.classify(seen)).await
    }

    /// One attempt of a plain client: its caller's request as given, from
    /// its exit, through the forwarder. `failed_by` becomes the route of the
    /// hop it failed at, where that is another than the job's (F644).
    async fn plain_attempt(&self, job: &PlainJob, failed_by: &mut PlainRoute) -> AttemptOutput {
        let Some(egress) = &self.plain else {
            return AttemptOutput::failed(
                Outcome::ProviderError,
                "plain_unavailable",
                Courtesy::NotTheSite,
            )
            .finally();
        };
        let endpoint = egress.plain_endpoint(job.route);
        let client = match self.manager.http().plain(&endpoint, &self.plain_user_agent) {
            Ok(client) => client,
            Err(error) => return Self::unavailable(&PersonaError::Http(error)),
        };
        let spec = PlainSpec {
            url: job.url.clone(),
            method: job.method.clone(),
            headers: job.headers.clone(),
            body: job.body.clone(),
            guard: Guard::Target(self.security.clone()),
            timeout: Some(job.timeout),
            max_body_bytes: job
                .max_body_bytes
                .and_then(|bytes| usize::try_from(bytes).ok()),
            max_redirects: None,
            hop_rules: job.hop_rules.clone(),
        };
        let exits = job.sites.as_deref().map(|sites| AttemptExits {
            executor: self,
            egress,
            sites,
            home: (
                host_of(&job.url)
                    .map(|host| kage_crawl::site::of_host(&host))
                    .unwrap_or_default(),
                job.route,
            ),
            used: Mutex::new(Vec::new()),
            last: Mutex::new(job.route),
        });
        let mark = self.denials_mark();
        let mut asked = Vec::new();
        let routed = exits.as_ref().map(|exits| {
            let exits: &dyn HopExits = exits;
            exits
        });
        let fetched = client.fetch_routed(&spec, &mut asked, routed).await;
        let hop_routes = exits.as_ref().map(AttemptExits::routes).unwrap_or_default();
        let fetched = match fetched {
            Ok(fetched) => fetched,
            Err(error) => {
                *failed_by = exits.as_ref().map_or(job.route, AttemptExits::last);
                // A hop the forwarder refused, under whichever exit it left by.
                return std::iter::once(job.route)
                    .chain(hop_routes.iter().copied())
                    .find_map(|route| self.refused_hop(Caller::Plain(route), mark, &asked))
                    .unwrap_or_else(|| {
                        let by = hop_routes.into_iter().map(Caller::Plain).collect();
                        Self::failed_asking(&error, asked, by)
                    });
            }
        };
        let (fetched, classification) = self.judge(fetched, &job.method).await;
        if classification.outcome.is_success()
            && let PlainRoute::Pool(proxy) = job.route
        {
            self.manager.pool().report_traffic_ok(proxy);
        }
        AttemptOutput {
            courtesy: courtesy_of(classification.outcome, Some(fetched.status)),
            classification,
            reason: None,
            status: Some(fetched.status),
            final_url: Some(fetched.final_url.to_string()),
            headers: fetched.headers.clone(),
            redirects: fetched
                .redirects()
                .iter()
                .map(|hop| hop.url.to_string())
                .collect(),
            timing: fetched.timing,
            page: None,
            fetched: Some(Box::new(fetched)),
            cookies_to_browser: None,
            cookies_to_http: None,
            behavior: None,
            flow: None,
            reached: Some(Reached::Typed),
            asked: Vec::new(),
            asked_by: Vec::new(),
            unopened: false,
            acted: false,
        }
    }

    /// Whose failure an attempt that got no answer from the site was: the
    /// proxy's, when the forwarder could not relay a connection of the
    /// caller to the attempt's own page because the proxy failed while the
    /// attempt ran (F108, `whose_failure`). A browser told a plain
    /// `http://` request that the forwarder had to close without an answer
    /// reports `navigation_failed`, as for a site that does not answer.
    /// The pool is told, so that the proxy is probed now; so it is where the
    /// time was up before a proxy that was asked had answered, whatever kept
    /// it (F569).
    fn whose(
        &self,
        output: AttemptOutput,
        (caller, url): (Caller, &Url),
        proxy: Option<ProxyId>,
        started: tokio::time::Instant,
    ) -> AttemptOutput {
        let output = whose_failure(self.meter.as_deref(), output, caller, url, started);
        let evidence = &output.classification.evidence;
        let unanswered = evidence.iter().any(|one| one == PROXY_UNANSWERED);
        if (output.reason.as_deref() == Some(PROXY_FAILED) || unanswered)
            && let Some(proxy) = proxy
        {
            if unanswered {
                tracing::info!(%proxy, "an attempt's time was up before its proxy answered");
            }
            self.manager.pool().report_traffic_failed(proxy);
        }
        output
    }

    fn unavailable(error: &PersonaError) -> AttemptOutput {
        let (reason, retryable) = plumbing(error);
        tracing::warn!(%error, reason, "an attempt could not be made");
        let output = AttemptOutput::failed(Outcome::ProviderError, reason, Courtesy::NotTheSite);
        if retryable { output } else { output.finally() }
    }

    /// [`Self::unavailable`] for a browser that was not opened or a client
    /// that was not made: no site was asked for anything (F422, F439).
    fn unopened(error: &PersonaError) -> AttemptOutput {
        AttemptOutput {
            unopened: true,
            ..Self::unavailable(error)
        }
    }

    fn last_page(&self, persona: PersonaId, domain: &str) -> Option<Url> {
        self.last_pages
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&(persona, domain.to_owned()))
            .map(|(url, _)| url.clone())
    }

    fn remember_page(&self, persona: PersonaId, domain: &str, url: Url) {
        let now = self.manager.clock().now();
        let mut pages = self
            .last_pages
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        // What nobody came back to for a day is forgotten.
        pages.retain(|_, (_, at)| now.duration_since(*at) < jiff::SignedDuration::from_hours(24));
        pages.insert((persona, domain.to_owned()), (url, now));
    }

    #[allow(clippy::too_many_lines)] // One attempt of the http path, from its client to its verdict.
    async fn http(&self, job: &AttemptJob) -> AttemptOutput {
        // A persona whose engine runs a newer browser goes on as it was moved
        // and stored (ADR 0024).
        let (persona, spec) = match self.manager.for_level_one(&job.persona).await {
            Ok(ready) => ready,
            // The planner only sends a persona with an http path; one that
            // lost it meanwhile is another persona's turn.
            Err(PersonaError::HttpPathOff { .. }) => {
                return AttemptOutput {
                    unopened: true,
                    ..AttemptOutput::failed(
                        Outcome::ProviderError,
                        "no_http_path",
                        Courtesy::NotTheSite,
                    )
                };
            }
            Err(error) => return Self::unopened(&error),
        };
        let persona = &persona;
        let (proxy, endpoint) = match self.manager.egress_for_page(persona, Via::Http).await {
            Ok(route) => route,
            Err(error) => return Self::unopened(&error),
        };
        // Until this returns, the persona after it on its proxy waits (F674).
        let _sending = match self.manager.contexts().sends(persona.id) {
            Ok(sending) => sending,
            Err(error) => return Self::unopened(&error),
        };
        let client = match self.manager.http().client(&spec, &endpoint).await {
            Ok(client) => client,
            Err(error) => return Self::unopened(&PersonaError::Http(error)),
        };
        let mut headers = job.headers.clone();
        let has_referer = headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("referer"));
        let mut reached = Reached::Typed;
        if !job.starts_visit && !has_referer {
            // A later page of a visit arrives from a page before it: the
            // one that holds the link to it when the attempt names one,
            // else the last one read.
            let from = match &job.arrival {
                Some(Arrival::Link { from, .. }) => Some(from.clone()),
                // Nothing it read leads here: it comes from nowhere.
                Some(Arrival::Typed) => None,
                None => self.last_page(persona.id, &job.domain),
            };
            if let Some(previous) = from {
                headers.push(("Referer".to_owned(), previous.to_string()));
                reached = Reached::Link { backs: None };
            }
        }
        let fetch = FetchSpec {
            url: job.url.clone(),
            method: job.method.clone(),
            headers,
            body: job.body.clone(),
            kind: job.kind,
            guard: Guard::Target(self.security.clone()),
            timeout: Some(job.timeout),
            max_body_bytes: job
                .max_body_bytes
                .and_then(|bytes| usize::try_from(bytes).ok()),
            max_redirects: None,
            hop_rules: job.hop_rules.clone(),
            fetch_subresources: None,
            seed: Some(job.seed),
        };
        let mark = self.denials_mark();
        let mut asked = Vec::new();
        let fetched = match client.fetch_traced(&fetch, &mut asked).await {
            Ok(fetched) => fetched,
            Err(error) => {
                return self
                    .refused_hop(Caller::Persona(persona.id), mark, &asked)
                    .unwrap_or_else(|| {
                        let output = Self::failed_asking(&error, asked, Vec::new());
                        match error {
                            HttpError::CorsRefused { answer, .. } => {
                                let judged = self.verdicts.classify(&observed_refusal(&answer));
                                refused_script(output, *answer, judged)
                            }
                            _ => output,
                        }
                    });
            }
        };

        let (fetched, classification) = self.judge(fetched, &job.method).await;
        if classification.outcome.is_success() {
            self.manager.pool().report_traffic_ok(proxy.id);
            self.remember_page(persona.id, &job.domain, fetched.final_url.clone());
        }
        AttemptOutput {
            courtesy: courtesy_of(classification.outcome, Some(fetched.status)),
            classification,
            reason: None,
            status: Some(fetched.status),
            final_url: Some(fetched.final_url.to_string()),
            headers: fetched.headers.clone(),
            redirects: fetched
                .redirects()
                .iter()
                .map(|hop| hop.url.to_string())
                .collect(),
            timing: fetched.timing,
            page: None,
            fetched: Some(Box::new(fetched)),
            cookies_to_browser: None,
            cookies_to_http: None,
            behavior: None,
            flow: None,
            reached: Some(reached),
            asked: Vec::new(),
            asked_by: Vec::new(),
            unopened: false,
            acted: false,
        }
    }

    /// A failed attempt of the http path with every address its client
    /// asked for and the other exits its hops left by: its own targets when
    /// whose failure it was is told (QA round three, level0-01: a hop whose
    /// tunnel the proxy refused read as the site's failure).
    fn failed_asking(error: &HttpError, asked: Vec<Url>, asked_by: Vec<Caller>) -> AttemptOutput {
        let mut output = Self::http_failure(error);
        if let HttpError::HopRefused { url, .. } = error {
            output.final_url = Some(url.clone());
            output.redirects = asked.iter().map(Url::to_string).collect();
        }
        output.asked = asked;
        output.asked_by = asked_by;
        output
    }

    fn http_failure(error: &HttpError) -> AttemptOutput {
        tracing::debug!(error = %loggable(error), "an http attempt failed");
        let mut output = match error {
            HttpError::Timeout { .. } => {
                AttemptOutput::failed(Outcome::Timeout, "timeout", Courtesy::ServerError)
            }
            HttpError::Denied(_) | HttpError::RedirectDenied(_) => {
                AttemptOutput::failed(Outcome::SsrfDenied, "ssrf_denied", Courtesy::NotTheSite)
            }
            HttpError::ProxyAuth | HttpError::Connect(_) => {
                AttemptOutput::failed(Outcome::ProviderError, "proxy_failed", Courtesy::NotTheSite)
            }
            // The site answered, with nothing that can be used.
            HttpError::TooManyRedirects { .. } => too_many_redirects(),
            HttpError::Tls(_) | HttpError::Request(_) | HttpError::Body(_) => {
                AttemptOutput::failed(
                    Outcome::ProviderError,
                    "connection_failed",
                    Courtesy::ServerError,
                )
            }
            // The site does not take the page's request, or sent it where no
            // browser goes. A script gets no answer then, and another persona
            // would be told the same.
            HttpError::CorsRefused { .. } => {
                AttemptOutput::failed(Outcome::ProviderError, CORS_REFUSED, Courtesy::Answered)
                    .finally()
            }
            // The request itself cannot be sent: no persona changes that.
            HttpError::Header(_)
            | HttpError::InvalidUrl(_)
            | HttpError::InvalidReferer(_)
            | HttpError::Method(_)
            | HttpError::Kind(_)
            | HttpError::InitiatorRequired
            | HttpError::PreflightRequired { .. }
            | HttpError::MixedContent { .. } => AttemptOutput::failed(
                Outcome::ProviderError,
                "invalid_request",
                Courtesy::NotTheSite,
            )
            .finally(),
            // The site answered, and nothing was asked of the address it
            // pointed at (F53). Whether it is made again is the pipeline's.
            HttpError::HopRefused { reason, .. } => {
                AttemptOutput::failed(Outcome::ProviderError, reason, Courtesy::Answered).finally()
            }
            // A hop to another site whose own exit cannot be had now (F166):
            // nothing of the hop was asked for, and no other address may.
            HttpError::HopExitUnavailable { .. } => AttemptOutput::failed(
                Outcome::ProviderError,
                "hop_exit_unavailable",
                Courtesy::NotTheSite,
            ),
            HttpError::Profile(_) | HttpError::Build(_) | HttpError::Cookies(_) => {
                AttemptOutput::failed(Outcome::ProviderError, "http_client", Courtesy::NotTheSite)
            }
        };
        output
            .classification
            .evidence
            .push(format!("error:{error}"));
        output
    }

    /// Lets the flow that asked with `permit` act, once it is written down
    /// that it does (F388). Where that cannot be written, or the job is not
    /// this process's any more, the flow is left waiting: it gives up by
    /// itself and has sent nothing. `acted` says afterwards whether the flow
    /// may have acted.
    async fn let_act(
        &self,
        job: &AttemptJob,
        context: uuid::Uuid,
        permit: uuid::Uuid,
        acted: &AtomicBool,
    ) {
        let now = self.manager.clock().now();
        match self.mark(job, now).await {
            Ok(true) => acted.store(true, Ordering::Relaxed),
            Ok(false) => {
                tracing::warn!(request = %job.request, "a flow asked to act that has ended or acted before; it is not let");
                return;
            }
            Err(error) => {
                tracing::warn!(request = %job.request, %error, "that a flow acts could not be written; it is not let");
                // It may have been, and only the answer was lost.
                if error.is_connection() {
                    self.remember_mark(job.request, now);
                    self.unmark(job, now).await;
                }
                return;
            }
        }
        let sidecar = self.manager.sidecars().of(job.persona.engine);
        match sidecar.permit_flow(context, permit).await {
            Ok(true) => return,
            Ok(false) => {}
            // Also where the sidecar knows no such permit or context: it may
            // have forgotten one that it let act.
            Err(error) => {
                tracing::warn!(request = %job.request, %error, "whether a flow was let act is not known; it counts as having acted");
                return;
            }
        }
        // It had given up, and sends nothing any more.
        if self.unmark(job, now).await {
            acted.store(false, Ordering::Relaxed);
        }
    }

    /// Writes down that the flow of `job` acts from `at` on. A mark an
    /// earlier attempt of this process left, whose flow was not let act, is
    /// taken back first: it would refuse every attempt after it. No other
    /// mark is touched, since its flow may have acted.
    async fn mark(&self, job: &AttemptJob, at: Timestamp) -> Result<bool, StoreError> {
        let requests = self.manager.store().requests();
        if requests.mark_acted(job.request, job.lease, at).await? {
            return Ok(true);
        }
        let left: Vec<Timestamp> = self
            .left_marks()
            .iter()
            .filter(|(request, _)| *request == job.request)
            .map(|(_, left)| *left)
            .collect();
        if left.is_empty() {
            return Ok(false);
        }
        for left in left {
            requests.unmark_acted(job.request, job.lease, left).await?;
        }
        requests.mark_acted(job.request, job.lease, at).await
    }

    fn left_marks(&self) -> MutexGuard<'_, Vec<(RequestId, Timestamp)>> {
        self.left_marks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Remembers a mark whose flow was not let act, also where it was taken
    /// back: its lost write may arrive only after that.
    fn remember_mark(&self, request: RequestId, at: Timestamp) {
        let mut left = self.left_marks();
        if left.len() >= LEFT_MARKS {
            left.remove(0);
        }
        left.push((request, at));
    }

    /// Takes back the mark this run set at `at` for a flow that was not let
    /// act, and says whether it is gone. A mark that stays only ends a flow
    /// that could have been run again.
    async fn unmark(&self, job: &AttemptJob, at: Timestamp) -> bool {
        let requests = self.manager.store().requests();
        let mut pauses = UNMARK_PAUSES.iter();
        loop {
            let error = match requests.unmark_acted(job.request, job.lease, at).await {
                Ok(()) => return true,
                Err(error) => error,
            };
            let again = error.is_connection() && !error.is_closed();
            let Some(pause) = pauses.next().filter(|_| again) else {
                tracing::warn!(request = %job.request, %error, "a flow that did not act stays marked as one that did");
                return false;
            };
            tokio::time::sleep(*pause).await;
        }
    }

    /// The flow of a browser attempt, run in the persona's context: the
    /// steps as the sidecar reported them and the page the flow ended on,
    /// every capture checked against the SSRF guard. `acted` says whether it
    /// was let act.
    async fn flow(
        &self,
        job: &AttemptJob,
        plan: &FlowPlan,
        context: uuid::Uuid,
        acted: &AtomicBool,
    ) -> Result<(Box<PageResult>, BehaviorApplied, FlowRun), Failed> {
        let (request, mut behavior) = flow_for(job, plan, &self.browser);
        let sidecar = self.manager.sidecars().of(job.persona.engine);
        let mark = self.denials_mark();
        let asked = ask_waiting(sidecar, context, job.timeout + BROWSER_GRACE, || {
            sidecar.flow(context, &request, |permit| {
                self.let_act(job, context, permit, acted)
            })
        })
        .await;
        let events = match asked {
            Ok(Ok(events)) => events,
            Ok(Err(error)) => {
                return Err(Box::new(Self::unavailable(&PersonaError::Browser(error))));
            }
            Err(_) => {
                return Err(Box::new(AttemptOutput::failed(
                    Outcome::Timeout,
                    "timeout",
                    Courtesy::ServerError,
                )));
            }
        };
        let mut steps = Vec::new();
        let mut last = None;
        for event in events {
            match event {
                FlowEvent::Step {
                    action,
                    capture,
                    duration_ms,
                    error,
                    index,
                    ok,
                    opened_tabs,
                    paced_ms,
                } => steps.push(FlowStep {
                    index: u32::try_from(index).unwrap_or(u32::MAX),
                    action,
                    ok,
                    duration_ms,
                    paced_ms,
                    error,
                    capture: capture.map(Box::new),
                    opened_tabs,
                }),
                FlowEvent::Final {
                    behavior,
                    ok,
                    result,
                } => last = Some((ok, Box::new(result), behavior)),
                // The client answers it and returns none.
                FlowEvent::Acts { .. } => {}
            }
        }
        let Some((ok, mut page, done)) = last else {
            // The client returns no events without the final one.
            return Err(Box::new(AttemptOutput::failed(
                Outcome::ProviderError,
                "sidecar_error",
                Courtesy::NotTheSite,
            )));
        };
        // What the persona did is told of the whole flow, not of the page it
        // ended on. Where nothing is, it dwelt nowhere, whatever was asked for
        // (F705).
        behavior.dwell = behavior.dwell.filter(|_| done.is_some());
        page.behavior = done;
        // Everything the flow brought back is checked like a navigation's
        // chain; one refused hop and nothing of the flow is kept. (A page
        // that is still the empty tab, after a `goto` that did not arrive,
        // has not been anywhere.)
        let denied = steps
            .iter()
            .filter_map(|step| step.capture.as_deref())
            .chain(std::iter::once(page.as_ref()))
            .find_map(|seen| ssrf::check_capture(seen, &self.security, self.max_redirects).err());
        // A step or the end that did not arrive because the forwarder
        // refused its address is the guard's refusal too (F102).
        let arrived = ok && page.error.is_none() && page.status.is_some();
        let refused = if arrived {
            None
        } else {
            let (hosts, silent) = flow_hosts(plan, &steps, &page);
            self.refused(Caller::Persona(job.persona.id), mark, &hosts, &silent)
        };
        if let Some(denial) = refused {
            ssrf::drop_captures(&mut page);
            let mut output = denied_by_forwarder(&denial);
            output.final_url = Some(page.final_url.clone());
            output.timing = timing_of(&page);
            output.page = Some(page);
            output.behavior = Some(behavior);
            return Err(Box::new(output));
        }
        // Under `security.resolve_on_host` every name the flow's pages
        // reached is judged by its addresses too (F57).
        let denied = if let Some(denied) = denied {
            Some(denied)
        } else {
            self.denied_by_address(flow_hops(&steps, &page)).await
        };
        if let Some(denied) = denied {
            tracing::warn!(
                context = %context,
                hop = denied.hop,
                reason = denied.reason.loggable(),
                "a flow visited what the SSRF guard refuses"
            );
            return Err(Box::new(denied_hop(denied, page, behavior)));
        }
        Ok((page, behavior, FlowRun { steps, ok }))
    }

    #[allow(clippy::too_many_lines)] // One attempt in a browser, from its context to its verdict.
    async fn browser(&self, job: &AttemptJob, acted: &AtomicBool) -> AttemptOutput {
        let persona = &job.persona;
        let (proxy, endpoint) = match self.manager.egress_for_page(persona, Via::Browser).await {
            Ok(route) => route,
            Err(error) => return Self::unopened(&error),
        };
        let (lease, moved) = match self.manager.open_browser(persona, &endpoint).await {
            Ok(opened) => opened,
            Err(error) => return Self::unopened(&error),
        };
        // A persona whose engine runs a newer browser goes on as it was
        // moved and stored.
        let persona = moved.as_ref().unwrap_or(persona);
        let context = lease.context();
        // A context another process left running an operation (a server
        // killed while its browser read a page) is that operation's until
        // it ends: waited for, as any busy context is (QA round three,
        // flows-01, lock-01), and only then this process's, whose browser
        // traffic the forwarder relays from then on (F241).
        if !lease.owned() {
            let sidecar = self.manager.sidecars().of(persona.engine);
            if !context_released(sidecar, context, job.timeout + BROWSER_GRACE).await {
                tracing::warn!(
                    persona = %persona.id,
                    %context,
                    "the persona's context ran another process's operation, or its sidecar could not say, until the attempt gave up"
                );
                lease.keep(false);
                return AttemptOutput::failed(
                    Outcome::ProviderError,
                    CONTEXT_BUSY,
                    Courtesy::NotTheSite,
                );
            }
            self.manager.own_browser(persona.id);
        }
        let origin = origin_of(&job.url);

        // What the http path earned for this origin goes into the browser
        // first. A persona without an http path has nothing to hand over.
        let mut cookies_to_browser = None;
        if let Some(origin) = &origin {
            let mut handed = self.manager.http_to_browser(persona, context, origin).await;
            // A context busy with another operation is waited for, as for
            // the page itself, and asked once more (#76's review): the
            // site's cookies were left behind with a warning.
            if matches!(&handed, Err(PersonaError::Browser(error)) if error.is_context_busy())
                && context_free(
                    self.manager.sidecars().of(persona.engine),
                    context,
                    job.timeout + BROWSER_GRACE,
                )
                .await
            {
                handed = self.manager.http_to_browser(persona, context, origin).await;
            }
            match handed {
                Ok(handoff) => cookies_to_browser = Some(handoff.moved),
                Err(PersonaError::HttpPathOff { .. }) => {}
                Err(error) => {
                    tracing::warn!(persona = %persona.id, %error, "cookies could not be handed to the browser");
                }
            }
        }
        // It may have been retired, or begun to cool, while its browser was
        // waited for: a page under way ends, no new one starts (F674, F682).
        if let Err(error) = self.manager.may_read(persona.id).await {
            lease.keep(false);
            return Self::unopened(&error);
        }

        let loaded = match &job.flow {
            Some(plan) => self.flow(job, plan, context, acted).await,
            None => self
                .navigate(job, context)
                .await
                .map(|(page, behavior)| (page, behavior, FlowRun::default())),
        };
        let (mut page, behavior, flow) = match loaded {
            Ok(loaded) => loaded,
            // The browser is in a state nobody knows, or was somewhere it
            // must not be: it is closed. A context that was busy with
            // another operation all along is that operation's, and stays.
            Err(output) => {
                if output.reason.as_deref() == Some(CONTEXT_BUSY) {
                    lease.keep(false);
                } else {
                    leave(lease).await;
                }
                return *output;
            }
        };

        // An answer that holds no page (no content, a file the browser
        // saved) is the site's: the document the tab still shows is not
        // its, and nothing of it is kept or read (F116, F120).
        let without_page = no_document(&page);
        if without_page.is_some() {
            page.dom_html = None;
            page.links = None;
            page.links_truncated = false;
        }
        // The bytes of a file the browser saved are the file's (F225; a
        // gzipped sitemap is read from them); a 204's are none.
        if without_page == Some(NoDocument::Empty) {
            page.raw_body = None;
            // The answer's own address: the tab's is the page before, which
            // a crawl would take for the page it landed on (crawl-02).
            page.final_url = answered_at(&page);
            page.title = None;
        }
        let failure = page_failure(&page);
        let mut classification = self.verdicts.judge_page(&page);
        // Judged by all that came; everything after this has what is kept.
        keep_only(&mut page, job.max_body_bytes);
        let mut reason = failure
            .as_ref()
            .filter(|_| !classification.outcome.is_block())
            .map(|failure| failure.reason.to_owned());
        if without_page == Some(NoDocument::File) {
            reason = Some("download".to_owned());
        }
        let status = page.status.and_then(|status| u16::try_from(status).ok());
        let mut courtesy = match &failure {
            Some(failure) if !classification.outcome.is_block() => failure.courtesy,
            _ => courtesy_of(classification.outcome, status),
        };
        // A wall the flow stopped on is told as one.
        if job.flow.is_some()
            && !classification.outcome.is_block()
            && let Some(stopped) = flow_failure(&flow, &page)
        {
            classification = unanswered(stopped.outcome, stopped.reason);
            classification.retryable = stopped.retryable;
            if let Some(failed) = flow.failed() {
                classification.evidence.push(format!(
                    "step:{}:{}",
                    failed.index,
                    failed.error.as_deref().unwrap_or_default()
                ));
            }
            reason = Some(stopped.reason.to_owned());
            courtesy = stopped.courtesy;
        }
        let outcome = classification.outcome;
        // A navigation that found no answer is booked to the address the
        // tab was sent to: one the SSRF guard refuses is no site's, and the
        // attempt is the guard's refusal, booked to no host, as it is where
        // the tab arrived there (the third review of #112). So is a failed
        // proxy's, which may turn out to be the site's failure once the
        // forwarder's notes are read (`blame_the_site`). Its name was
        // judged by its addresses with the page's chain.
        let at_an_address = (courtesy == Courtesy::ServerError
            && found_no_answer(outcome, reason.as_deref()))
            || reason.as_deref() == Some(PROXY_FAILED);
        if at_an_address && let Err(denied) = ssrf::check_unanswered(&page, &self.security) {
            tracing::warn!(
                context = %context,
                reason = denied.reason.loggable(),
                "a page sent the tab to an address the SSRF guard refuses, which never answered"
            );
            leave(lease).await;
            return denied_hop(denied, page, behavior);
        }

        let mut cookies_to_http = None;
        if outcome.is_success() {
            self.manager.pool().report_traffic_ok(proxy.id);
            // What the browser earned goes to the persona's http jar.
            if let Some(origin) = &origin {
                match self.manager.browser_to_http(persona, context, origin).await {
                    Ok(handoff) => cookies_to_http = Some(handoff.moved),
                    Err(PersonaError::HttpPathOff { .. }) => {}
                    Err(error) => {
                        tracing::warn!(persona = %persona.id, %error, "cookies could not be handed to the http path");
                    }
                }
            }
            lease.keep(job.keeps_visiting);
        } else if outcome.is_block() {
            // It leaves: no reload, no cookies of the wall, the window
            // closed.
            leave(lease).await;
        } else {
            lease.keep(false);
        }

        AttemptOutput {
            courtesy,
            reason,
            classification,
            status,
            final_url: Some(page.final_url.clone()),
            headers: page
                .headers
                .iter()
                .map(|header| Header {
                    name: header.name.clone(),
                    value: header.value.clone(),
                })
                .collect(),
            redirects: page.redirects.iter().map(|hop| hop.url.clone()).collect(),
            timing: timing_of(&page),
            reached: job.flow.is_none().then(|| reached_of(&page)),
            page: Some(page),
            fetched: None,
            cookies_to_browser,
            cookies_to_http,
            behavior: Some(behavior),
            flow: job.flow.is_some().then_some(flow),
            asked: Vec::new(),
            asked_by: Vec::new(),
            unopened: false,
            acted: false,
        }
    }

    /// The one page of a browser attempt, with its redirect chain checked.
    async fn navigate(
        &self,
        job: &AttemptJob,
        context: uuid::Uuid,
    ) -> Result<(Box<PageResult>, BehaviorApplied), Failed> {
        let (request, behavior) = navigation_for(job, &self.browser);
        let sidecar = self.manager.sidecars().of(job.persona.engine);
        let mark = self.denials_mark();
        // The attempt is waited for as long as this page may take: the time
        // to reach it, the patience drawn for it and its dwell. No page is
        // left after a time that is the same for every page.
        let wall = navigation_bound(&request) + NAVIGATION_GRACE;
        let asked = ask_waiting(sidecar, context, wall, || {
            sidecar.navigate_checked(context, &request, &self.security, self.max_redirects)
        })
        .await;
        let navigation = match asked {
            Ok(Ok(navigation)) => navigation,
            Ok(Err(error)) => {
                return Err(Box::new(Self::unavailable(&PersonaError::Browser(error))));
            }
            Err(_) => {
                return Err(Box::new(AttemptOutput::failed(
                    Outcome::Timeout,
                    "timeout",
                    Courtesy::ServerError,
                )));
            }
        };
        match navigation {
            Navigation::Page(mut page) => {
                note_consent(job.persona.engine.as_str(), &request, &page);
                // A page that did not arrive because the forwarder refused
                // its address is the guard's refusal, not a failed network.
                let arrived = page.error.is_none() && page.status.is_some();
                if !arrived
                    && let Some(denial) = self.refused(
                        Caller::Persona(job.persona.id),
                        mark,
                        &hosts_of(&page),
                        &silent_hosts_of(&page),
                    )
                {
                    ssrf::drop_captures(&mut page);
                    let mut output = denied_by_forwarder(&denial);
                    output.final_url = Some(page.final_url.clone());
                    output.timing = timing_of(&page);
                    output.page = Some(page);
                    output.behavior = Some(behavior);
                    return Err(Box::new(output));
                }
                // Under `security.resolve_on_host` every name of the chain is
                // judged by its addresses too, as the http path judges its
                // hops (F57).
                let hops = hops_with_unanswered(ssrf::chain_hops(&page), &page);
                if let Some(denied) = self.denied_by_address(hops).await {
                    return Err(Box::new(denied_hop(denied, page, behavior)));
                }
                Ok((page, behavior))
            }
            Navigation::SsrfDenied { denied, result } => {
                Err(Box::new(denied_hop(denied, result, behavior)))
            }
        }
    }
}

#[async_trait]
impl AttemptExecutor for PathExecutor {
    async fn run(&self, job: &AttemptJob) -> AttemptOutput {
        // The bytes of the attempt count toward its domain.
        let _label = self
            .meter
            .as_ref()
            .map(|meter| meter.label(job.persona.id, &job.domain));
        let started = tokio::time::Instant::now();
        let acted = AtomicBool::new(false);
        let output = match job.render {
            Render::Http => self.http(job).await,
            Render::Browser => self.browser(job, &acted).await,
        };
        let caller = Caller::Persona(job.persona.id);
        let proxy = Some(job.persona.proxy_id);
        let mut output = self.whose(output, (caller, &job.url), proxy, started);
        let of = (job.persona.id, &job.url, job.render);
        output.unopened |= kept_out(self.meter.as_deref(), &output, of, started);
        output.acted = acted.into_inner();
        output
    }

    async fn plain(&self, job: &PlainJob) -> AttemptOutput {
        // A plain client's bytes count toward the host they went to, at
        // the forwarder.
        let started = tokio::time::Instant::now();
        let mut failed_by = job.route;
        let output = self.plain_attempt(job, &mut failed_by).await;
        // The pool is told of the exit the failed hop left by: the ones
        // before it had carried their answers.
        let proxy = match failed_by {
            PlainRoute::Pool(proxy) => Some(proxy),
            PlainRoute::Host => None,
        };
        self.whose(output, (Caller::Plain(job.route), &job.url), proxy, started)
    }

    async fn settle(&self, job: &AttemptJob) {
        // Held while it is waited for: a context nobody holds may be closed
        // for another persona's room, which the busy sidecar refuses, and
        // Kage would forget a context that still fills the sidecar.
        let Some(lease) = self.manager.contexts().hold(job.persona.id).await else {
            return;
        };
        // The sidecar ends the flow within the time Kage would have waited
        // for it: nothing of it runs past that. Counted from the cut, which
        // may come after a wait for a busy context.
        let bound = job.timeout + BROWSER_GRACE;
        let sidecar = self.manager.sidecars().of(lease.engine());
        if !context_free(sidecar, lease.context(), bound).await {
            tracing::warn!(
                persona = %job.persona.id,
                "the context of a cut flow was still busy when its time ran out"
            );
        }
        lease.keep(false);
    }
}

/// An http attempt's error as it goes into the log: a redirect target the
/// server sent is named by its origin only, never with its path or query,
/// where signed URLs and tokens travel (F144, secrecy-12). Every other
/// error names no target the caller did not give.
fn loggable(error: &HttpError) -> String {
    match error {
        HttpError::RedirectDenied(denied) => format!(
            "redirect hop {} to {} denied: {}",
            denied.hop,
            sent_origin(&denied.location),
            denied.reason.loggable(),
        ),
        HttpError::TooManyRedirects { max, location } => format!(
            "more than {max} redirects; the last one pointed at {}",
            sent_origin(location)
        ),
        HttpError::HopExitUnavailable { url, reason } => format!(
            "the redirect to {} was not followed: {reason}",
            sent_origin(url)
        ),
        HttpError::HopRefused { url, reason } => format!(
            "the redirect to {} was not followed: {reason}",
            sent_origin(url)
        ),
        other => other.to_string(),
    }
}

/// The scheme, host and port of a URL a server sent, or a placeholder for
/// one that has none.
fn sent_origin(location: &str) -> String {
    Url::parse(location)
        .ok()
        .and_then(|url| origin_of(&url))
        .unwrap_or_else(|| "a location without a host".to_owned())
}

/// What the answer of the http path came to, as `classify` judges it. Its
/// body is decoded and judged off the async threads, unless it is small.
async fn judge_fetched(
    fetched: Fetched,
    method: &http::Method,
    classify: impl FnOnce(&Observation) -> Classification + Send + 'static,
) -> (Fetched, Classification) {
    let method = method.clone();
    aside::read(fetched.body.len(), move || {
        let classification = classify(&observe_fetched(&method, &fetched));
        (fetched, classification)
    })
    .await
}

#[cfg(test)]
mod tests {
    use std::net::IpAddr;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use async_trait::async_trait;
    use kage_browser::contract::{DwellMode, EXAMPLES_JSON, PageResult};
    use kage_core::classifier::SignatureSet;
    use kage_core::config::BrowserConfig;
    use kage_core::domain::{Header, Timing};
    use kage_core::outcome::Outcome;
    use kage_core::policy::{DomainPolicies, EffectivePolicy};
    use kage_core::schedule::politeness::Courtesy;
    use kage_core::seed::Seed;
    use kage_core::ssrf::{SsrfDenial, SsrfPolicy};
    use kage_http::{Fetched, HopResolver, HttpError, Refusal, Stage};
    use url::Url;

    use super::{
        AttemptOutput, BehaviorWish, NAMES_AT_ONCE, NAMES_WITHIN, PathExecutor, Reached,
        behavior_for, blame_the_proxy, denied_by_forwarder, draw_dwell, entry_from, hosts_of,
        judge_fetched, judged_names, keep_only, kept_out, observed_refusal, origin_of, reached_of,
        refused_script, step_failure, unanswered, whose_failure,
    };
    use crate::forwarder::{Caller, Denials, PlainRoute};

    #[tokio::test]
    async fn a_large_body_is_judged_on_another_thread_and_a_small_one_in_place() {
        let here = std::thread::current().id();
        let limit = kage_http::aside::READ_IN_PLACE_BYTES;
        for (bytes, in_place) in [(0, true), (limit, true), (limit + 1, false)] {
            let page = Fetched {
                status: 200,
                final_url: Url::parse("http://kage.test/page").unwrap(),
                http_version: "http/1.1",
                headers: Vec::new(),
                body: vec![b'a'; bytes].into(),
                truncated: false,
                hops: Vec::new(),
                downgraded: false,
                timing: Timing::default(),
                subresources: None,
                text_cache: kage_http::TextCache::default(),
            };
            let judged_on = Arc::new(Mutex::new(None));
            let on = Arc::clone(&judged_on);
            let (fetched, judged) = judge_fetched(page.clone(), &http::Method::GET, move |seen| {
                *on.lock().unwrap() = Some(std::thread::current().id());
                assert_eq!((seen.body.len(), seen.document), (bytes, true));
                unanswered(Outcome::Ok, "judged")
            })
            .await;
            assert_eq!(fetched, page);
            assert_eq!(judged, unanswered(Outcome::Ok, "judged"));
            let judged_on = judged_on.lock().unwrap().unwrap();
            assert_eq!(judged_on == here, in_place, "{bytes}");
        }
    }

    /// Names whose servers never answer (`dead-*`: four seconds each), names
    /// that take 600 ms (`slow-*`), and others that are public at once.
    #[derive(Debug, Default)]
    struct SlowNames {
        asked: Mutex<Vec<String>>,
        /// How many are looked up now, and the most there were.
        running: Mutex<(usize, usize)>,
    }

    #[async_trait]
    impl HopResolver for SlowNames {
        async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>, String> {
            self.asked.lock().unwrap().push(host.to_owned());
            {
                let mut running = self.running.lock().unwrap();
                running.0 += 1;
                running.1 = running.1.max(running.0);
            }
            let dead = host.starts_with("dead-");
            if dead {
                tokio::time::sleep(Duration::from_secs(4)).await;
            } else if host.starts_with("slow-") {
                tokio::time::sleep(Duration::from_millis(600)).await;
            }
            self.running.lock().unwrap().0 -= 1;
            if dead {
                return Err("no answer".to_owned());
            }
            Ok(vec![IpAddr::from([93, 184, 216, 34])])
        }
    }

    /// A hop at a name of `example.org`, and whether nothing answered there.
    fn hop(at: usize, name: &str, silent: bool) -> (usize, Url, bool) {
        let url = Url::parse(&format!("https://{name}.example.org/{at}")).unwrap();
        (at, url, silent)
    }

    /// The second review of #124's follow-up: a page that sent its tab to
    /// sixty names no server answers for holds its persona for the time all
    /// lookups of a page have, and not for theirs; what answered is looked
    /// up all the same, and a name once.
    #[tokio::test(start_paused = true)]
    async fn the_names_of_a_page_are_looked_up_once_and_within_one_time() {
        let names = Arc::new(SlowNames::default());
        let resolver: Arc<dyn HopResolver> = names.clone();
        let mut hops: Vec<_> = (0..60)
            .map(|at| hop(at, &format!("dead-{at}"), true))
            .collect();
        hops.extend((60..70).map(|at| hop(at, "dead-0", true)));
        hops.push(hop(70, "landing", false));
        hops.push(hop(71, "landing", false));
        let begun = tokio::time::Instant::now();

        let judged = judged_names(&resolver, &hops, &SsrfPolicy::default(), NAMES_WITHIN).await;

        assert_eq!(begun.elapsed(), NAMES_WITHIN);
        assert_eq!(judged["landing.example.org"], Ok(()));
        // Eight at a time, four seconds each: two rounds are done and the
        // third is cut off. Of a name that was cut off nothing is said.
        for at in 0..60 {
            let name = format!("dead-{at}.example.org");
            let said = (at < 16).then(|| Err(SsrfDenial::Unresolved(name.clone())));
            assert_eq!(judged.get(&name), said.as_ref(), "{name}");
        }
        let asked = names.asked.lock().unwrap().clone();
        assert_eq!(asked[0], "landing.example.org");
        let once: std::collections::BTreeSet<&String> = asked.iter().collect();
        assert_eq!((once.len(), asked.len()), (25, 25), "{asked:?}");
        assert_eq!(names.running.lock().unwrap().1, NAMES_AT_ONCE);
    }

    /// The third review: a flow over twenty hosts whose names take a while
    /// is no flow over names that do not exist.
    #[tokio::test(start_paused = true)]
    async fn the_names_of_a_long_flow_are_looked_up_in_time() {
        let resolver: Arc<dyn HopResolver> = Arc::new(SlowNames::default());
        let hops: Vec<_> = (0..20)
            .map(|at| hop(at, &format!("slow-{at}"), false))
            .collect();
        let begun = tokio::time::Instant::now();
        let judged = judged_names(&resolver, &hops, &SsrfPolicy::default(), NAMES_WITHIN).await;
        assert_eq!(judged.len(), 20);
        assert!(judged.values().all(Result::is_ok), "{judged:?}");
        assert_eq!(begun.elapsed(), Duration::from_millis(1800));
    }

    #[test]
    fn a_goto_that_stopped_at_the_sites_own_error_answer_is_the_sites() {
        // QA round three, browser-02: the flow's last page is the empty
        // `404` the browser replaced with its own page.
        let examples: serde_json::Value = serde_json::from_str(EXAMPLES_JSON).unwrap();
        let mut page: PageResult =
            serde_json::from_value(examples["PageResult"][0].clone()).unwrap();
        page.status = Some(404);
        page.dom_html = None;
        page.raw_body = None;
        page.error = Some(kage_browser::contract::NavigationError {
            code: kage_browser::contract::NavigationErrorCode::NavigationFailed,
            message: "the browser could not load it".to_owned(),
            net_error: None,
        });
        let error = "navigation_failed: the browser could not load it";
        let at = |url: &str| {
            let mut page = page.clone();
            page.final_url = url.to_owned();
            step_failure(error, &page)
        };
        // Inside a tunnel: the site answered, no other persona is asked.
        let answered = at("https://shop.kage.test/gone");
        assert_eq!(answered.outcome, Outcome::ProviderError);
        assert_eq!(answered.reason, "flow_step_failed");
        assert_eq!(answered.courtesy, Courtesy::Answered);
        assert!(!answered.retryable);
        // Over plain http the proxy may have answered: a failed connection.
        let unknown = at("http://shop.kage.test/gone");
        assert_eq!(unknown.reason, "navigation_failed");
        assert_eq!(unknown.courtesy, Courtesy::ServerError);
        assert!(unknown.retryable);
        // A server error stays one.
        let mut failing = page.clone();
        failing.final_url = "https://shop.kage.test/gone".to_owned();
        failing.status = Some(503);
        assert_eq!(step_failure(error, &failing).reason, "navigation_failed");
    }

    #[test]
    fn a_redirect_targets_path_and_query_never_reach_the_log() {
        // F144 (secrecy-12): at debug a failed http attempt is logged; the
        // hop it names keeps its origin only.
        use kage_core::ssrf::{RedirectDenied, SsrfDenial};
        let denied = HttpError::RedirectDenied(RedirectDenied {
            hop: 1,
            location: "http://192.0.2.1/cb?token=secret-value".to_owned(),
            reason: SsrfDenial::Scheme("ftp".to_owned()),
        });
        let too_many = HttpError::TooManyRedirects {
            max: 10,
            location: "https://shop.kage.test:8443/next?tok=secret-value".to_owned(),
        };
        let unparsed = HttpError::RedirectDenied(RedirectDenied {
            hop: 2,
            location: "http://[::1/x?token=secret-value".to_owned(),
            reason: SsrfDenial::InvalidUrl("http://[::1/x?token=secret-value".to_owned()),
        });
        let hop = HttpError::HopExitUnavailable {
            url: "https://other.kage.test/a/b?token=secret-value".to_owned(),
            reason: "its exit cannot carry traffic now".to_owned(),
        };
        let refused = HttpError::HopRefused {
            url: "https://other.kage.test/a/b?token=secret-value".to_owned(),
            reason: super::REDIRECT_DENIED,
        };
        let lines: Vec<String> = [&denied, &too_many, &unparsed, &hop, &refused]
            .into_iter()
            .map(super::loggable)
            .collect();
        assert_eq!(
            lines,
            [
                "redirect hop 1 to http://192.0.2.1 denied: scheme \"ftp\" is not allowed, only http and https are",
                "more than 10 redirects; the last one pointed at https://shop.kage.test:8443",
                "redirect hop 2 to a location without a host denied: the location is not a valid URL",
                "the redirect to https://other.kage.test was not followed: its exit cannot carry traffic now",
                "the redirect to https://other.kage.test was not followed: redirect_denied",
            ]
        );
        for (error, line) in [&denied, &too_many, &unparsed, &hop, &refused]
            .into_iter()
            .zip(&lines)
        {
            assert!(error.to_string().contains("secret-value"));
            assert!(
                !line.contains("secret-value") && !line.contains("/cb"),
                "{line}"
            );
        }
        assert_eq!(
            super::loggable(&HttpError::Request("reset")),
            HttpError::Request("reset").to_string()
        );
    }

    /// The real path of F108: a forwarder on loopback in front of one
    /// proxy per persona, its meter, and `whose_failure`.
    mod at_the_proxy {
        use std::collections::HashSet;
        use std::net::SocketAddr;
        use std::sync::Arc;
        use std::time::Duration;

        use async_trait::async_trait;
        use base64::Engine as _;
        use kage_core::domain::{ProxyEndpoint, ProxyScheme, Render};
        use kage_core::ids::{PersonaId, ProxyId};
        use kage_core::outcome::Outcome;
        use kage_core::schedule::politeness::Courtesy;
        use kage_core::secret::Secret;
        use kage_persona::Via;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::{TcpListener, TcpStream};
        use url::Url;

        use super::{AttemptOutput, kept_out, whose_failure};
        use crate::forwarder::{
            Caller, Forwarder, ForwarderSettings, PlainRoute, RouteRefusal, Routes, SystemResolver,
            Tokens, Upstream,
        };

        const KEY: [u8; 32] = [9; 32];

        /// Persona `dead` leaves through a proxy nobody listens on;
        /// persona `refusing` through one that answers every tunnel with a
        /// status of its own (`refusing_proxy`).
        #[derive(Debug)]
        struct Two {
            dead: (PersonaId, ProxyEndpoint),
            refusing: (PersonaId, ProxyEndpoint),
        }

        #[async_trait]
        impl Routes for Two {
            async fn upstream(&self, persona: PersonaId) -> Result<Upstream, RouteRefusal> {
                [&self.dead, &self.refusing]
                    .into_iter()
                    .find(|(one, _)| *one == persona)
                    .map(|(_, endpoint)| Upstream::Proxy(endpoint.clone()))
                    .ok_or(RouteRefusal::UnknownPersona)
            }

            async fn plain(&self, _: PlainRoute) -> Result<Upstream, RouteRefusal> {
                Err(RouteRefusal::NotConfigured)
            }
        }

        fn endpoint(at: SocketAddr) -> ProxyEndpoint {
            ProxyEndpoint {
                id: ProxyId::new(),
                host: at.ip().to_string(),
                port: at.port(),
                username: Secret::new("user"),
                password: Secret::new("pass"),
                scheme: ProxyScheme::Http,
            }
        }

        /// A proxy that cannot reach the target, as it says to every tunnel.
        const BAD_GATEWAY: &[u8] = b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n";

        /// A provider that will not carry the target, as it says to every tunnel.
        const FORBIDDEN: &[u8] = b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n";

        /// A proxy that opens every tunnel, to a site that hangs up at once.
        const OPENED: &[u8] = b"HTTP/1.1 200 Connection established\r\n\r\n";

        /// A proxy that reads each request head and answers `answer`.
        async fn refusing_proxy(answer: &'static [u8]) -> SocketAddr {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let at = listener.local_addr().unwrap();
            tokio::spawn(async move {
                while let Ok((mut stream, _)) = listener.accept().await {
                    tokio::spawn(async move {
                        let mut head = Vec::new();
                        let mut byte = [0_u8; 1];
                        while !head.ends_with(b"\r\n\r\n") {
                            match stream.read(&mut byte).await {
                                Ok(1) => head.push(byte[0]),
                                _ => return,
                            }
                        }
                        let _ = stream.write_all(answer).await;
                    });
                }
            });
            at
        }

        /// An address nobody listens on, and the socket that holds it: bound
        /// but never listening, so a connection to it is refused and no other
        /// test's listener takes its port while the test runs (a port merely
        /// freed could be, and the dead proxy would answer).
        fn dead_proxy() -> (SocketAddr, tokio::net::TcpSocket) {
            let socket = tokio::net::TcpSocket::new_v4().unwrap();
            socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
            (socket.local_addr().unwrap(), socket)
        }

        /// Sends `head` through the forwarder as `persona`, under the
        /// credential it hands out (F241), and reads whatever comes back
        /// until the forwarder closes.
        async fn ask(forwarder: &Forwarder, persona: PersonaId, head: &str) -> String {
            ask_by(Via::Http, forwarder, persona, head).await
        }

        /// [`ask`], as the client that leaves `via`.
        async fn ask_by(via: Via, forwarder: &Forwarder, persona: PersonaId, head: &str) -> String {
            let egress = forwarder.egress();
            let handed = egress.endpoint_for(persona, ProxyId::new(), via);
            let credential = base64::engine::general_purpose::STANDARD.encode(format!(
                "{}:{}",
                handed.username.expose(),
                handed.password.expose()
            ));
            let mut client = TcpStream::connect(forwarder.local_addr()).await.unwrap();
            let request = head.replace(
                "\r\n\r\n",
                &format!("\r\nProxy-Authorization: Basic {credential}\r\n\r\n"),
            );
            client.write_all(request.as_bytes()).await.unwrap();
            let mut answer = Vec::new();
            let _ =
                tokio::time::timeout(Duration::from_secs(5), client.read_to_end(&mut answer)).await;
            String::from_utf8_lossy(&answer).into_owned()
        }

        fn unanswered(outcome: Outcome, reason: &str) -> AttemptOutput {
            AttemptOutput::failed(outcome, reason, Courtesy::ServerError)
        }

        /// A forwarder on loopback over `routes`, serving until aborted.
        async fn forwarder(
            routes: Arc<dyn Routes>,
        ) -> (Arc<Forwarder>, tokio::task::JoinHandle<()>) {
            let settings = ForwarderSettings {
                advertised: ("kage".to_owned(), 0),
                connect_timeout: Duration::from_secs(2),
                idle_timeout: Duration::from_secs(5),
                max_connections: 16,
                operator_hosts: HashSet::new(),
                private_names: HashSet::new(),
                resolver: Arc::new(SystemResolver),
                resolve_names: false,
            };
            forwarder_with(settings, routes).await
        }

        /// The same with settings of the test's own.
        async fn forwarder_with(
            settings: ForwarderSettings,
            routes: Arc<dyn Routes>,
        ) -> (Arc<Forwarder>, tokio::task::JoinHandle<()>) {
            let (forwarder, listener) = Forwarder::bind(
                "127.0.0.1:0".parse().unwrap(),
                settings,
                Tokens::new(&KEY),
                routes,
            )
            .await
            .unwrap();
            let served = Arc::clone(&forwarder);
            let serving = tokio::spawn(async move {
                forwarder
                    .serve(listener, std::future::pending::<()>())
                    .await;
            });
            (served, serving)
        }

        /// F211: Kage's own forwarder refusing a credential that names a
        /// persona (`407`, a token that is not its own) is noted by that
        /// persona, and a page of it that failed meanwhile, even with a
        /// tunnel of the persona to its target open, ended at the
        /// forwarder: `forwarder_refused`, neither the site's failure nor
        /// the proxy's.
        #[tokio::test]
        async fn a_credential_the_forwarder_refused_is_neither_the_sites_nor_the_proxys() {
            let (dead, refusing) = (PersonaId::new(), PersonaId::new());
            let (gone, _held) = dead_proxy();
            let (forwarder, serving) = forwarder(Arc::new(Two {
                dead: (dead, endpoint(gone)),
                refusing: (refusing, endpoint(refusing_proxy(BAD_GATEWAY).await)),
            }))
            .await;
            let meter = Arc::clone(forwarder.meter());
            let page = Url::parse("https://shop.kage.test/a").unwrap();
            let started = tokio::time::Instant::now();
            // A tunnel of the persona to the page's target was open, as a
            // browser keeps one from an earlier page.
            let open = meter.open_tunnel(Caller::Persona(refusing), "shop.kage.test", 443);
            drop(open);

            let mut client = TcpStream::connect(forwarder.local_addr()).await.unwrap();
            let credential = base64::engine::general_purpose::STANDARD
                .encode(format!("{refusing}:not-the-token"));
            client
                .write_all(
                    format!(
                        "CONNECT shop.kage.test:443 HTTP/1.1\r\nHost: shop.kage.test:443\r\n\
                         Proxy-Authorization: Basic {credential}\r\n\r\n"
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            let mut answer = Vec::new();
            let _ =
                tokio::time::timeout(Duration::from_secs(5), client.read_to_end(&mut answer)).await;
            assert!(String::from_utf8_lossy(&answer).starts_with("HTTP/1.1 407"));
            assert!(meter.credential_refused_since(
                Caller::Persona(refusing),
                [("shop.kage.test", 443)],
                started
            ));

            let failed =
                AttemptOutput::failed(Outcome::ProviderError, "proxy_failed", Courtesy::NotTheSite);
            let output = whose_failure(
                Some(&meter),
                failed.clone(),
                Caller::Persona(refusing),
                &page,
                started,
            );
            assert_eq!(output.reason.as_deref(), Some("forwarder_refused"));
            assert_eq!(output.outcome(), Outcome::ProviderError);
            assert_eq!(output.courtesy, Courtesy::NotTheSite);
            assert!(output.classification.retryable);
            // Another persona, another target, an answer of the site: as
            // they were (the open tunnel makes the first the site's).
            let other = whose_failure(Some(&meter), failed, Caller::Persona(dead), &page, started);
            assert_ne!(other.reason.as_deref(), Some("forwarder_refused"));
            let elsewhere = Url::parse("https://other.kage.test/").unwrap();
            let output = whose_failure(
                Some(&meter),
                unanswered(Outcome::Timeout, "timeout"),
                Caller::Persona(refusing),
                &elsewhere,
                started,
            );
            assert_eq!(output.reason.as_deref(), Some("timeout"));
            let mut answered = unanswered(Outcome::ProviderError, "proxy_failed");
            answered.status = Some(502);
            let output = whose_failure(
                Some(&meter),
                answered,
                Caller::Persona(refusing),
                &page,
                started,
            );
            assert_eq!(output.reason.as_deref(), Some("proxy_failed"));
            // A user name that names nobody is noted for nobody.
            assert_eq!(Tokens::claimed("someone"), None);
            serving.abort();
        }

        /// Nobody here may send anything any more.
        #[derive(Debug)]
        struct Gone;

        #[async_trait]
        impl Routes for Gone {
            async fn upstream(&self, _: PersonaId) -> Result<Upstream, RouteRefusal> {
                Err(RouteRefusal::PersonaNotActive)
            }

            async fn plain(&self, _: PlainRoute) -> Result<Upstream, RouteRefusal> {
                Err(RouteRefusal::NotConfigured)
            }
        }

        /// F674: a page whose persona began to cool, or went, while it was
        /// under way counted against the site, for which the forwarder had
        /// refused it the connection.
        #[tokio::test]
        async fn a_page_whose_persona_may_send_nothing_any_more_is_not_the_sites_failure() {
            let persona = PersonaId::new();
            let (forwarder, serving) = forwarder(Arc::new(Gone)).await;
            let meter = Arc::clone(forwarder.meter());
            let page = Url::parse("https://shop.kage.test/a").unwrap();
            let started = tokio::time::Instant::now();
            let connect = "CONNECT other.kage.test:443 HTTP/1.1\r\nHost: other.kage.test\r\n\r\n";
            let answer = ask(&forwarder, persona, connect).await;
            assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");

            let ended = |persona, output| {
                let caller = Caller::Persona(persona);
                whose_failure(Some(&meter), output, caller, &page, started)
            };
            let led = |mut output: AttemptOutput| {
                output.final_url = Some("https://other.kage.test/b".to_owned());
                output
            };
            // As a browser and the http client name it, or as a failed proxy.
            for reason in ["navigation_failed", "connection_failed", "proxy_failed"] {
                let failed = led(unanswered(Outcome::ProviderError, reason));
                let output = ended(persona, failed.clone());
                assert_eq!(output.reason.as_deref(), Some("persona_gone"), "{reason}");
                assert_eq!(output.outcome(), Outcome::ProviderError);
                assert_eq!(output.courtesy, Courtesy::NotTheSite);
                assert!(output.classification.retryable);
                // Another persona's page is as it was.
                let other = ended(PersonaId::new(), failed);
                assert_eq!(other.reason.as_deref(), Some(reason));
            }
            // So are a page that was refused nothing of its own, and one
            // that has the site's answer.
            let own = ended(persona, unanswered(Outcome::Timeout, "timeout"));
            assert_eq!(own.reason.as_deref(), Some("timeout"));
            let mut answered = led(unanswered(Outcome::ProviderError, "navigation_failed"));
            answered.status = Some(503);
            let answered = ended(persona, answered);
            assert_eq!(answered.reason.as_deref(), Some("navigation_failed"));
            assert_eq!(answered.courtesy, Courtesy::ServerError);
            serving.abort();
        }

        #[tokio::test]
        async fn only_a_proxy_that_failed_the_attempts_own_page_is_blamed() {
            let (dead, refusing) = (PersonaId::new(), PersonaId::new());
            let (gone, _held) = dead_proxy();
            let (forwarder, serving) = forwarder(Arc::new(Two {
                dead: (dead, endpoint(gone)),
                refusing: (refusing, endpoint(refusing_proxy(BAD_GATEWAY).await)),
            }))
            .await;
            let meter = Arc::clone(forwarder.meter());
            let page = Url::parse("http://shop.kage.test/a").unwrap();

            // The true positive: the page's plain request reached no proxy,
            // and the forwarder closed it without an answer.
            let started = tokio::time::Instant::now();
            let answer = ask(
                &forwarder,
                dead,
                "GET http://shop.kage.test/a HTTP/1.1\r\nHost: shop.kage.test\r\n\r\n",
            )
            .await;
            assert_eq!(answer, "");
            let output = whose_failure(
                Some(&meter),
                unanswered(Outcome::ProviderError, "navigation_failed"),
                Caller::Persona(dead),
                &page,
                started,
            );
            assert_eq!(output.reason.as_deref(), Some("proxy_failed"));
            assert_eq!(output.courtesy, Courtesy::NotTheSite);
            // Its page on another host is not blamed for it.
            let other = Url::parse("http://other.kage.test/").unwrap();
            let output = whose_failure(
                Some(&meter),
                unanswered(Outcome::Timeout, "timeout"),
                Caller::Persona(dead),
                &other,
                started,
            );
            assert_eq!(output.reason.as_deref(), Some("timeout"));
            assert_eq!(output.courtesy, Courtesy::ServerError);

            // The false positive: the proxy answered a tunnel to a third
            // party's host, and to the page's own, with `502`. The page timed
            // out: that is the site's, not the proxy's, and no refusal of
            // the target either (F189).
            let started = tokio::time::Instant::now();
            for authority in ["cdn.kage.test:443", "shop.kage.test:443"] {
                let answer = ask(
                    &forwarder,
                    refusing,
                    &format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n\r\n"),
                )
                .await;
                assert!(answer.starts_with("HTTP/1.1 502"), "{answer}");
            }
            let secure = Url::parse("https://shop.kage.test/a").unwrap();
            for url in [&page, &secure] {
                let output = whose_failure(
                    Some(&meter),
                    unanswered(Outcome::Timeout, "timeout"),
                    Caller::Persona(refusing),
                    url,
                    started,
                );
                assert_eq!(output.reason.as_deref(), Some("timeout"), "{url}");
                assert_eq!(output.courtesy, Courtesy::ServerError, "{url}");
            }
            // And another persona's failure is never this one's.
            let output = whose_failure(
                Some(&meter),
                unanswered(Outcome::ProviderError, "navigation_failed"),
                Caller::Persona(refusing),
                &page,
                started,
            );
            assert_eq!(output.reason.as_deref(), Some("navigation_failed"));
            serving.abort();
        }

        /// F450, F459: a proxy that refused the provider's login for the
        /// tunnel of the client's only request, or that could not be
        /// connected to, let nothing through to the site. One that was asked
        /// and did not answer does not say so for certain, nor does any where
        /// a request went before it or a tunnel was open.
        #[tokio::test]
        async fn only_a_tunnel_never_asked_for_kept_the_attempt_from_the_site() {
            const LOGIN: &[u8] = b"HTTP/1.1 407 Proxy Authentication Required\r\n\
                Proxy-Authenticate: Basic realm=\"provider\"\r\nContent-Length: 0\r\n\r\n";
            let (dead, refusing) = (PersonaId::new(), PersonaId::new());
            let (gone, _held) = dead_proxy();
            let (forwarder, serving) = forwarder(Arc::new(Two {
                dead: (dead, endpoint(gone)),
                refusing: (refusing, endpoint(refusing_proxy(LOGIN).await)),
            }))
            .await;
            let meter = Arc::clone(forwarder.meter());
            let page = Url::parse("https://shop.kage.test/a").unwrap();
            let earlier = Url::parse("https://first.kage.test/").unwrap();
            let started = tokio::time::Instant::now();
            for persona in [dead, refusing] {
                let connect = "CONNECT shop.kage.test:443 HTTP/1.1\r\nHost: shop.kage.test\r\n\r\n";
                ask(&forwarder, persona, connect).await;
            }
            // The proxy's `407`, or the site's own, for a plain request.
            let plain = "GET http://shop.kage.test/a HTTP/1.1\r\nHost: shop.kage.test\r\n\r\n";
            let answer = ask(&forwarder, refusing, plain).await;
            assert!(answer.starts_with("HTTP/1.1 407"), "{answer}");

            let asked = |persona, reason: &str, asked: &[&Url], since| {
                let output = AttemptOutput {
                    asked: asked.iter().map(|url| (*url).clone()).collect(),
                    ..AttemptOutput::failed(Outcome::ProviderError, reason, Courtesy::NotTheSite)
                };
                let of = (persona, &page, Render::Http);
                kept_out(Some(&meter), &output, of, since)
            };
            assert!(asked(refusing, "proxy_failed", &[&page], started));
            assert!(asked(dead, "proxy_failed", &[&page], started));
            // The persona's browser opened nothing: another client's tunnel.
            let of = (refusing, &page, Render::Browser);
            let failed =
                AttemptOutput::failed(Outcome::ProviderError, "proxy_failed", Courtesy::NotTheSite);
            assert!(!kept_out(Some(&meter), &failed, of, started));
            assert!(!asked(refusing, "timeout", &[&page], started));
            assert!(!asked(
                refusing,
                "proxy_failed",
                &[&earlier, &page],
                started
            ));
            assert!(!asked(refusing, "proxy_failed", &[], started));
            let plain = Url::parse("http://shop.kage.test/a").unwrap();
            assert!(!asked(refusing, "proxy_failed", &[&plain], started));
            // One that began later saw nothing of it.
            tokio::time::sleep(Duration::from_millis(5)).await;
            let later = tokio::time::Instant::now();
            assert!(!asked(refusing, "proxy_failed", &[&page], later));
            // Another connection got through meanwhile.
            drop(meter.open_tunnel(Caller::Persona(refusing), "shop.kage.test", 443));
            assert!(!asked(refusing, "proxy_failed", &[&page], started));
            serving.abort();
        }

        /// The first to ask for a proxy waits until it is let on, and leaves
        /// by another than everybody after it.
        #[derive(Debug)]
        struct FirstWaits {
            first: ProxyEndpoint,
            others: ProxyEndpoint,
            asked: std::sync::atomic::AtomicUsize,
            waits: tokio::sync::Notify,
            goes_on: tokio::sync::Notify,
        }

        #[async_trait]
        impl Routes for FirstWaits {
            async fn upstream(&self, _: PersonaId) -> Result<Upstream, RouteRefusal> {
                if self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                    self.waits.notify_one();
                    self.goes_on.notified().await;
                    return Ok(Upstream::Proxy(self.first.clone()));
                }
                Ok(Upstream::Proxy(self.others.clone()))
            }

            async fn plain(&self, _: PlainRoute) -> Result<Upstream, RouteRefusal> {
                Err(RouteRefusal::NotConfigured)
            }
        }

        /// F459: while another connection of the browser is still on its way
        /// to the proxy it may yet get through to a site, though the page's
        /// own tunnel was kept out. So it may have once its proxy was asked,
        /// for an attempt that ran meanwhile, and not for a later one.
        #[tokio::test]
        async fn a_browser_is_not_kept_out_while_another_connection_is_on_its_way() {
            let persona = PersonaId::new();
            let (gone, _held) = dead_proxy();
            let routes = Arc::new(FirstWaits {
                first: endpoint(refusing_proxy(BAD_GATEWAY).await),
                others: endpoint(gone),
                asked: std::sync::atomic::AtomicUsize::new(0),
                waits: tokio::sync::Notify::new(),
                goes_on: tokio::sync::Notify::new(),
            });
            let (forwarder, serving) = forwarder(routes.clone()).await;
            forwarder.egress().own_browser(persona);
            let page = Url::parse("https://shop.kage.test/a").unwrap();
            let started = tokio::time::Instant::now();
            let kept_out = |started| {
                let output = AttemptOutput::failed(
                    Outcome::ProviderError,
                    "proxy_failed",
                    Courtesy::NotTheSite,
                );
                let of = (persona, &page, Render::Browser);
                kept_out(Some(forwarder.meter()), &output, of, started)
            };

            let beside = tokio::spawn({
                let forwarder = Arc::clone(&forwarder);
                async move {
                    let connect =
                        "CONNECT cdn.kage.test:443 HTTP/1.1\r\nHost: cdn.kage.test\r\n\r\n";
                    ask_by(Via::Browser, &forwarder, persona, connect).await
                }
            });
            routes.waits.notified().await;
            let connect = "CONNECT shop.kage.test:443 HTTP/1.1\r\nHost: shop.kage.test\r\n\r\n";
            let answer = ask_by(Via::Browser, &forwarder, persona, connect).await;
            assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");
            assert!(!kept_out(started));

            routes.goes_on.notify_one();
            let answer = beside.await.unwrap();
            assert!(answer.starts_with("HTTP/1.1 502"), "{answer}");
            assert!(!kept_out(started));

            tokio::time::sleep(Duration::from_millis(5)).await;
            let later = tokio::time::Instant::now();
            assert!(!kept_out(later));
            ask_by(Via::Browser, &forwarder, persona, connect).await;
            assert!(kept_out(later));
            serving.abort();
        }

        /// QA round four's guard-03: a proxy that answers the tunnel to the
        /// attempt's own target with a `5xx` could not reach the target
        /// (spec §8.3, F108). The client names that a failed proxy; it was
        /// `proxy_failed`, the proxy's, at every level.
        #[tokio::test]
        #[allow(clippy::too_many_lines)] // One forwarder, and every note that outranks its 5xx.
        async fn a_tunnel_the_proxy_answered_with_a_5xx_is_the_targets_failed_connection() {
            let (dead, refusing) = (PersonaId::new(), PersonaId::new());
            let (gone, _held) = dead_proxy();
            let (forwarder, serving) = forwarder(Arc::new(Two {
                dead: (dead, endpoint(gone)),
                refusing: (refusing, endpoint(refusing_proxy(BAD_GATEWAY).await)),
            }))
            .await;
            let meter = Arc::clone(forwarder.meter());
            let secure = Url::parse("https://shop.kage.test/a").unwrap();
            let started = tokio::time::Instant::now();
            let answer = ask(
                &forwarder,
                refusing,
                "CONNECT shop.kage.test:443 HTTP/1.1\r\nHost: shop.kage.test:443\r\n\r\n",
            )
            .await;
            assert!(answer.starts_with("HTTP/1.1 502"), "{answer}");
            // The browser and the http client name that tunnel a failed
            // proxy; it is the target's failed connection all the same,
            // the site's, retried as it was, and the pool is not told.
            let failed_proxy = || {
                AttemptOutput::failed(Outcome::ProviderError, "proxy_failed", Courtesy::NotTheSite)
            };
            let mut browser = failed_proxy();
            let examples: serde_json::Value =
                serde_json::from_str(kage_browser::contract::EXAMPLES_JSON).unwrap();
            browser.page = Some(Box::new(
                serde_json::from_value::<kage_browser::contract::PageResult>(
                    examples["PageResult"][0].clone(),
                )
                .unwrap(),
            ));
            for (failed, named) in [
                (failed_proxy(), "connection_failed"),
                (browser, "navigation_failed"),
            ] {
                let retryable = failed.classification.retryable;
                let output = whose_failure(
                    Some(&meter),
                    failed,
                    Caller::Persona(refusing),
                    &secure,
                    started,
                );
                assert_eq!(
                    output.classification.outcome,
                    Outcome::ProviderError,
                    "{named}"
                );
                assert_eq!(output.reason.as_deref(), Some(named));
                assert_eq!(output.courtesy, Courtesy::ServerError, "{named}");
                assert_eq!(output.classification.retryable, retryable, "{named}");
                assert!(
                    output
                        .classification
                        .evidence
                        .contains(&"target_unreached:proxy_failed".to_owned()),
                    "{:?}",
                    output.classification.evidence
                );
            }
            // Another persona's, or a tunnel the proxy never answered so,
            // is the proxy's as it was.
            let output = whose_failure(
                Some(&meter),
                failed_proxy(),
                Caller::Persona(dead),
                &secure,
                started,
            );
            assert_eq!(output.reason.as_deref(), Some("proxy_failed"));
            let output = whose_failure(
                Some(&meter),
                failed_proxy(),
                Caller::Persona(refusing),
                &Url::parse("https://other.kage.test/").unwrap(),
                started,
            );
            assert_eq!(output.reason.as_deref(), Some("proxy_failed"));

            // An attempt that began after the 5xx saw nothing of it.
            tokio::time::sleep(Duration::from_millis(5)).await;
            let later = tokio::time::Instant::now();
            let output = whose_failure(
                Some(&meter),
                failed_proxy(),
                Caller::Persona(refusing),
                &secure,
                later,
            );
            assert_eq!(output.reason.as_deref(), Some("proxy_failed"));
            // What the forwarder noted of the proxy itself still wins: its
            // refusal of the target, and its own failure.
            meter.note_unreached(Caller::Persona(refusing), "both.kage.test", 443);
            meter.note_refused(Caller::Persona(refusing), "both.kage.test", 443, 403);
            let output = whose_failure(
                Some(&meter),
                failed_proxy(),
                Caller::Persona(refusing),
                &Url::parse("https://both.kage.test/").unwrap(),
                started,
            );
            assert_eq!(output.reason.as_deref(), Some("proxy_refused"));
            meter.note_unrelayed(Caller::Persona(refusing), "shop.kage.test", 443);
            let output = whose_failure(
                Some(&meter),
                failed_proxy(),
                Caller::Persona(refusing),
                &secure,
                started,
            );
            assert_eq!(output.reason.as_deref(), Some("proxy_failed"));
            assert_eq!(output.courtesy, Courtesy::NotTheSite);
            serving.abort();
        }

        /// A host persona's route, from the host's own connection.
        #[derive(Debug)]
        struct HostRoute(PersonaId);

        #[async_trait]
        impl Routes for HostRoute {
            async fn upstream(&self, persona: PersonaId) -> Result<Upstream, RouteRefusal> {
                if persona == self.0 {
                    Ok(Upstream::Direct)
                } else {
                    Err(RouteRefusal::UnknownPersona)
                }
            }

            async fn plain(&self, route: PlainRoute) -> Result<Upstream, RouteRefusal> {
                match route {
                    PlainRoute::Host => Ok(Upstream::Direct),
                    PlainRoute::Pool(_) => Err(RouteRefusal::NotConfigured),
                }
            }
        }

        /// `shop.kage.test` is this machine; every other name has no address.
        #[derive(Debug)]
        struct ShopHere;

        #[async_trait]
        impl kage_http::HopResolver for ShopHere {
            async fn resolve(&self, host: &str) -> Result<Vec<std::net::IpAddr>, String> {
                if host == "shop.kage.test" {
                    Ok(vec![std::net::Ipv4Addr::LOCALHOST.into()])
                } else {
                    Err(format!("{host} is unknown"))
                }
            }
        }

        /// The one name of a proxy that no lookup ever answers.
        #[derive(Debug)]
        struct NeverFound;

        #[async_trait]
        impl kage_http::HopResolver for NeverFound {
            async fn resolve(&self, _: &str) -> Result<Vec<std::net::IpAddr>, String> {
                std::future::pending().await
            }
        }

        /// The forwarder names a host without the dot it may end with, and an
        /// attempt whose page has one asks for that host: the proxy's refusal
        /// of it, and a proxy that was asked for nothing, are the attempt's.
        #[tokio::test]
        async fn a_host_with_a_dot_at_its_end_is_the_one_the_forwarder_noted() {
            let (dead, refusing) = (PersonaId::new(), PersonaId::new());
            let (gone, _held) = dead_proxy();
            let (forwarder, serving) = forwarder(Arc::new(Two {
                dead: (dead, endpoint(gone)),
                refusing: (refusing, endpoint(refusing_proxy(FORBIDDEN).await)),
            }))
            .await;
            let meter = Arc::clone(forwarder.meter());
            let dotted = Url::parse("https://Shop.Kage.Test./a").unwrap();
            let home = Url::parse("https://first.kage.test/").unwrap();
            let started = tokio::time::Instant::now();
            for persona in [dead, refusing] {
                let connect =
                    "CONNECT shop.kage.test.:443 HTTP/1.1\r\nHost: shop.kage.test.\r\n\r\n";
                ask(&forwarder, persona, connect).await;
            }

            // Asked for itself, and where a page led to it.
            let mut led = unanswered(Outcome::ProviderError, "navigation_failed");
            led.final_url = Some(dotted.to_string());
            let asked = unanswered(Outcome::ProviderError, "navigation_failed");
            for (output, url) in [(asked, &dotted), (led, &home)] {
                let caller = Caller::Persona(refusing);
                let output = whose_failure(Some(&meter), output, caller, url, started);
                assert_eq!(output.reason.as_deref(), Some("proxy_refused"), "{url}");
                assert_eq!(output.courtesy, Courtesy::NotTheSite, "{url}");
            }
            let failed = AttemptOutput {
                asked: vec![dotted.clone()],
                ..AttemptOutput::failed(
                    Outcome::ProviderError,
                    "proxy_failed",
                    Courtesy::NotTheSite,
                )
            };
            let of = (dead, &dotted, Render::Http);
            assert!(kept_out(Some(&meter), &failed, of, started));
            serving.abort();
        }

        /// Routes the database does not say.
        #[derive(Debug)]
        struct StoreAway;

        #[async_trait]
        impl Routes for StoreAway {
            async fn upstream(&self, _: PersonaId) -> Result<Upstream, RouteRefusal> {
                Err(RouteRefusal::StoreUnavailable)
            }

            async fn plain(&self, _: PlainRoute) -> Result<Upstream, RouteRefusal> {
                Err(RouteRefusal::StoreUnavailable)
            }
        }

        /// A connection that got no route because the database did not answer
        /// failed at neither the proxy nor the site, whatever the client names
        /// it. A client that had followed a redirect stopped at the address it
        /// got no route to, so that a `POST` it sent is not sent again.
        #[tokio::test]
        async fn a_route_the_database_did_not_say_is_no_failure_of_the_proxy() {
            let persona = PersonaId::new();
            let (forwarder, serving) = forwarder(Arc::new(StoreAway)).await;
            let page = Url::parse("https://shop.kage.test/a").unwrap();
            let first = Url::parse("https://first.kage.test/").unwrap();
            let started = tokio::time::Instant::now();
            let connect = "CONNECT shop.kage.test:443 HTTP/1.1\r\nHost: shop.kage.test\r\n\r\n";
            let answer = ask(&forwarder, persona, connect).await;
            assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");
            let judged = |output, url| {
                let caller = Caller::Persona(persona);
                whose_failure(Some(forwarder.meter()), output, caller, url, started)
            };
            let proxy_failed = |asked: &[&Url]| AttemptOutput {
                asked: asked.iter().map(|url| (*url).clone()).collect(),
                ..AttemptOutput::failed(
                    Outcome::ProviderError,
                    "proxy_failed",
                    Courtesy::NotTheSite,
                )
            };

            for output in [
                proxy_failed(&[&page]),
                unanswered(Outcome::ProviderError, "navigation_failed"),
            ] {
                let output = judged(output, &page);
                assert_eq!(output.reason.as_deref(), Some("store_unavailable"));
                assert_eq!(output.courtesy, Courtesy::NotTheSite);
                assert!(output.classification.retryable);
                assert!(!output.asked_before_it_stopped());
            }
            let led = judged(proxy_failed(&[&first, &page]), &first);
            assert_eq!(led.reason.as_deref(), Some("store_unavailable"));
            assert_eq!(led.final_url.as_deref(), Some(page.as_str()));
            assert_eq!(led.redirects, [first.to_string()]);
            assert!(led.stopped_at_hop() && led.asked_before_it_stopped());
            // Another page's failure stays what it was.
            let other = judged(proxy_failed(&[&first]), &first);
            assert_eq!(other.reason.as_deref(), Some("proxy_failed"));
            serving.abort();
        }

        /// F569: the attempt's time is up while its proxy has said nothing.
        /// One that had not taken the connection failed: the attempt is the
        /// proxy's. One that was asked may wait for the site: the attempt
        /// stays a `timeout` and says so, for a tunnel as for a plain
        /// request. One that opened the tunnel did answer: nothing is said
        /// of it.
        #[tokio::test]
        async fn a_time_that_is_up_before_the_proxy_answered_is_told() {
            let (away, silent) = (PersonaId::new(), PersonaId::new());
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let mut unfound = endpoint(listener.local_addr().unwrap());
            unfound.host = "proxy.kage.test".to_owned();
            let settings = ForwarderSettings {
                advertised: ("kage".to_owned(), 0),
                connect_timeout: Duration::from_secs(30),
                idle_timeout: Duration::from_secs(30),
                max_connections: 16,
                operator_hosts: HashSet::new(),
                private_names: HashSet::new(),
                resolver: Arc::new(NeverFound),
                resolve_names: false,
            };
            let routes = Two {
                dead: (away, unfound),
                refusing: (silent, endpoint(listener.local_addr().unwrap())),
            };
            let (forwarder, serving) = forwarder_with(settings, Arc::new(routes)).await;
            // It takes every connection and never answers.
            let holding = tokio::spawn(async move {
                let mut held = Vec::new();
                while let Ok((connection, _)) = listener.accept().await {
                    held.push(connection);
                }
            });
            let meter = Arc::clone(forwarder.meter());
            let timeout = || unanswered(Outcome::Timeout, "timeout");
            let tunnel = "CONNECT shop.kage.test:443 HTTP/1.1\r\nHost: shop.kage.test:443\r\n\r\n";
            let plain = "GET http://shop.kage.test/a HTTP/1.1\r\nHost: shop.kage.test\r\n\r\n";

            for (persona, scheme, head, reason, evidence) in [
                (
                    away,
                    "https",
                    tunnel,
                    "proxy_failed",
                    "site_saw_nothing:timeout",
                ),
                (
                    away,
                    "http",
                    plain,
                    "proxy_failed",
                    "site_saw_nothing:timeout",
                ),
                (silent, "https", tunnel, "timeout", "proxy_unanswered"),
                (silent, "http", plain, "timeout", "proxy_unanswered"),
            ] {
                let page = Url::parse(&format!("{scheme}://shop.kage.test/a")).unwrap();
                let started = tokio::time::Instant::now();
                let caller = Caller::Persona(persona);
                // The client hangs up when its time is up, and the forwarder
                // still waits.
                let asked = ask(&forwarder, persona, head);
                let time = Duration::from_millis(500);
                assert!(tokio::time::timeout(time, asked).await.is_err());

                let output = whose_failure(Some(&meter), timeout(), caller, &page, started);
                assert_eq!(output.reason.as_deref(), Some(reason), "{scheme}");
                let said = &output.classification.evidence;
                assert!(said.contains(&evidence.to_owned()), "{scheme}: {said:?}");
                // Another failure, or an attempt that began later, is as it was.
                let reset = unanswered(Outcome::ProviderError, "connection_failed");
                let other = whose_failure(Some(&meter), reset, caller, &page, started);
                assert_eq!(other.reason.as_deref(), Some("connection_failed"));
                let now = tokio::time::Instant::now();
                let later = whose_failure(Some(&meter), timeout(), caller, &page, now);
                assert_eq!(later.reason.as_deref(), Some("timeout"));
                assert_eq!(later.classification.evidence, ["failure:timeout"]);
            }
            holding.abort();
            serving.abort();
        }

        /// F246 (#92's review, guard-03's road without a proxy): under
        /// `egress.mode: direct` (a host persona, or level 0 from the
        /// host), a target none of whose addresses answers, or that has
        /// none, is the target's failed connection: the client's failed
        /// proxy is the site's failure, with a server error's courtesy,
        /// and never `proxy_failed`, which would report the host's own
        /// connection to the pool as a failed proxy.
        #[tokio::test]
        async fn a_target_the_hosts_connection_could_not_reach_is_the_sites_failure() {
            let persona = PersonaId::new();
            let settings = ForwarderSettings {
                advertised: ("kage".to_owned(), 0),
                connect_timeout: Duration::from_millis(500),
                idle_timeout: Duration::from_secs(5),
                max_connections: 16,
                operator_hosts: HashSet::new(),
                private_names: HashSet::from(["shop.kage.test".to_owned()]),
                resolver: Arc::new(ShopHere),
                resolve_names: false,
            };
            let (forwarder, listener) = Forwarder::bind(
                "127.0.0.1:0".parse().unwrap(),
                settings,
                Tokens::new(&KEY),
                Arc::new(HostRoute(persona)),
            )
            .await
            .unwrap();
            let meter = Arc::clone(forwarder.meter());
            let serving =
                tokio::spawn(Arc::clone(&forwarder).serve(listener, std::future::pending::<()>()));
            let (gone, _held) = dead_proxy();
            let port = gone.port();
            let failed_proxy = || {
                AttemptOutput::failed(Outcome::ProviderError, "proxy_failed", Courtesy::NotTheSite)
            };

            for host in ["shop.kage.test", "nowhere.kage.test"] {
                let page = Url::parse(&format!("https://{host}:{port}/a")).unwrap();
                let started = tokio::time::Instant::now();
                let authority = format!("{host}:{port}");
                let answer = ask(
                    &forwarder,
                    persona,
                    &format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n\r\n"),
                )
                .await;
                assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");
                let output = whose_failure(
                    Some(&meter),
                    failed_proxy(),
                    Caller::Persona(persona),
                    &page,
                    started,
                );
                assert_eq!(
                    output.reason.as_deref(),
                    Some("connection_failed"),
                    "{host}"
                );
                assert_eq!(output.courtesy, Courtesy::ServerError, "{host}");
                assert!(
                    output
                        .classification
                        .evidence
                        .contains(&"target_unreached:proxy_failed".to_owned()),
                    "{:?}",
                    output.classification.evidence
                );
            }
            serving.abort();
        }

        /// QA round two's tls-03 and tls-01 (F170): the proxy opened the
        /// page's own tunnel, and the client still named a failed proxy:
        /// Firefox does for a site's own `407` inside TLS. That was the
        /// site's answer, a failed navigation (a failed connection on the
        /// http path) with a server error's courtesy, and the pool is not
        /// told; a tunnel to another target, or another persona's, changes
        /// nothing, nor does an answer the site gave.
        #[tokio::test]
        async fn a_failed_proxy_whose_tunnel_was_open_was_the_sites_answer() {
            let (dead, opening) = (PersonaId::new(), PersonaId::new());
            let (gone, _held) = dead_proxy();
            let (forwarder, serving) = forwarder(Arc::new(Two {
                dead: (dead, endpoint(gone)),
                refusing: (opening, endpoint(refusing_proxy(OPENED).await)),
            }))
            .await;
            let meter = Arc::clone(forwarder.meter());
            let secure = Url::parse("https://www.tlsf4.test/p407").unwrap();
            let proxy_failed = || {
                AttemptOutput::failed(Outcome::ProviderError, "proxy_failed", Courtesy::NotTheSite)
            };

            let started = tokio::time::Instant::now();
            // Before any tunnel: the proxy's, as it was.
            let output = whose_failure(
                Some(&meter),
                proxy_failed(),
                Caller::Persona(opening),
                &secure,
                started,
            );
            assert_eq!(output.reason.as_deref(), Some("proxy_failed"));
            let answer = ask(
                &forwarder,
                opening,
                "CONNECT www.tlsf4.test:443 HTTP/1.1\r\nHost: www.tlsf4.test:443\r\n\r\n",
            )
            .await;
            assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");

            // A browser's page.
            let mut browser = proxy_failed();
            let examples: serde_json::Value =
                serde_json::from_str(kage_browser::contract::EXAMPLES_JSON).unwrap();
            browser.page = Some(Box::new(
                serde_json::from_value::<kage_browser::contract::PageResult>(
                    examples["PageResult"][0].clone(),
                )
                .unwrap(),
            ));
            let output = whose_failure(
                Some(&meter),
                browser,
                Caller::Persona(opening),
                &secure,
                started,
            );
            assert_eq!(output.reason.as_deref(), Some("navigation_failed"));
            assert_eq!(output.classification.outcome, Outcome::ProviderError);
            assert_eq!(output.courtesy, Courtesy::ServerError);
            assert!(
                output
                    .classification
                    .evidence
                    .contains(&"tunnel_opened:proxy_failed".to_owned()),
                "{:?}",
                output.classification.evidence
            );
            // The http path.
            let output = whose_failure(
                Some(&meter),
                proxy_failed(),
                Caller::Persona(opening),
                &secure,
                started,
            );
            assert_eq!(output.reason.as_deref(), Some("connection_failed"));
            assert_eq!(output.courtesy, Courtesy::ServerError);

            // Another target, another persona, an attempt that began after
            // the tunnel closed, an answer: nothing changes. The forwarder
            // lets go of the tunnel just after the client saw it close.
            let mut after = tokio::time::Instant::now();
            for _ in 0..100 {
                if !meter.relayed_since(Caller::Persona(opening), [("www.tlsf4.test", 443)], after)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
                after = tokio::time::Instant::now();
            }
            for (caller, url, since) in [
                (opening, "https://other.tlsf4.test/", started),
                (dead, "https://www.tlsf4.test/p407", started),
                (opening, "https://www.tlsf4.test/p407", after),
            ] {
                let output = whose_failure(
                    Some(&meter),
                    proxy_failed(),
                    Caller::Persona(caller),
                    &Url::parse(url).unwrap(),
                    since,
                );
                assert_eq!(output.reason.as_deref(), Some("proxy_failed"), "{url}");
            }
            let mut answered = proxy_failed();
            answered.status = Some(407);
            let output = whose_failure(
                Some(&meter),
                answered,
                Caller::Persona(opening),
                &secure,
                started,
            );
            assert_eq!(output.reason.as_deref(), Some("proxy_failed"));
            serving.abort();
        }

        /// QA round three's level0-01: at level 0 a redirect hop whose
        /// tunnel the proxy refused ends at the refusal, `proxy_refused`,
        /// as the same target asked for directly and a browser's hop do
        /// (F189): the hop the client failed on is among the attempt's own
        /// targets, and a hop to another site counts under the exit it left
        /// by (F166). It was `connection_failed`, the site's, retried and
        /// booked as the site's server error.
        #[tokio::test]
        async fn a_level_0_hop_whose_tunnel_the_proxy_refused_ended_at_the_refusal() {
            let meter = crate::forwarder::Meter::default();
            let home = Caller::Plain(PlainRoute::Pool(ProxyId::new()));
            let other = Caller::Plain(PlainRoute::Pool(ProxyId::new()));
            let page = Url::parse("https://www.tlsf1.test/hop").unwrap();
            let hop = Url::parse("https://www.tlsf1.test:9443/there").unwrap();
            let started = tokio::time::Instant::now();
            // The first page's tunnel opened, the hop's the proxy refused.
            drop(meter.open_tunnel(home, "www.tlsf1.test", 443));
            meter.note_refused(home, "www.tlsf1.test", 9443, 403);

            let failed = unanswered(Outcome::ProviderError, "connection_failed");
            // Without the hop among its targets the failure read as the
            // site's (the finding).
            let output = whose_failure(Some(&meter), failed.clone(), home, &page, started);
            assert_eq!(output.reason.as_deref(), Some("connection_failed"));
            let mut asked = failed.clone();
            asked.asked = vec![page.clone(), hop];
            let output = whose_failure(Some(&meter), asked, home, &page, started);
            assert_eq!(output.reason.as_deref(), Some("proxy_refused"));
            assert_eq!(output.classification.outcome, Outcome::ProviderError);
            assert_eq!(output.courtesy, Courtesy::NotTheSite);
            assert!(!output.classification.retryable);

            // A hop to another site, which left by that site's own exit.
            let first = Url::parse("https://www.l0j.test/").unwrap();
            meter.note_refused(other, "www.l0o.test", 9443, 403);
            let mut cross = failed;
            cross.asked = vec![
                first.clone(),
                Url::parse("https://www.l0o.test:9443/").unwrap(),
            ];
            let output = whose_failure(Some(&meter), cross.clone(), home, &first, started);
            assert_eq!(output.reason.as_deref(), Some("connection_failed"));
            cross.asked_by = vec![other];
            let output = whose_failure(Some(&meter), cross, home, &first, started);
            assert_eq!(output.reason.as_deref(), Some("proxy_refused"));
            assert!(!output.classification.retryable);
        }

        #[tokio::test]
        async fn a_page_whose_own_tunnel_the_proxy_refused_ended_at_the_refusal() {
            let (dead, refusing) = (PersonaId::new(), PersonaId::new());
            let (gone, _held) = dead_proxy();
            let (forwarder, serving) = forwarder(Arc::new(Two {
                dead: (dead, endpoint(gone)),
                refusing: (refusing, endpoint(refusing_proxy(FORBIDDEN).await)),
            }))
            .await;
            let meter = Arc::clone(forwarder.meter());
            let page = Url::parse("http://shop.kage.test/a").unwrap();
            let secure = Url::parse("https://shop.kage.test/a").unwrap();

            // The provider refused a tunnel to a third party's host, and to
            // the page's own, with `403`. That is no failure of the proxy: a
            // page whose own tunnel was refused ended at the proxy's
            // refusal, nothing against the site or the proxy and no other
            // persona asked (F189); a page on another port timed out by
            // itself.
            let started = tokio::time::Instant::now();
            for authority in ["cdn.kage.test:443", "shop.kage.test:443"] {
                let answer = ask(
                    &forwarder,
                    refusing,
                    &format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n\r\n"),
                )
                .await;
                assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");
            }
            let output = whose_failure(
                Some(&meter),
                unanswered(Outcome::Timeout, "timeout"),
                Caller::Persona(refusing),
                &page,
                started,
            );
            assert_eq!(output.reason.as_deref(), Some("timeout"));
            assert_eq!(output.courtesy, Courtesy::ServerError);
            // The browser names the refused tunnel a failed proxy, or a
            // failed navigation: either is the proxy's refusal.
            for failed in [
                AttemptOutput::failed(Outcome::ProviderError, "proxy_failed", Courtesy::NotTheSite),
                unanswered(Outcome::ProviderError, "navigation_failed"),
                unanswered(Outcome::Timeout, "timeout"),
            ] {
                let named = failed.reason.clone();
                let output = whose_failure(
                    Some(&meter),
                    failed,
                    Caller::Persona(refusing),
                    &secure,
                    started,
                );
                assert_eq!(
                    output.classification.outcome,
                    Outcome::ProviderError,
                    "{named:?}"
                );
                assert_eq!(output.reason.as_deref(), Some("proxy_refused"), "{named:?}");
                assert_eq!(output.courtesy, Courtesy::NotTheSite, "{named:?}");
                assert!(!output.classification.retryable, "{named:?}");
                assert!(
                    output
                        .classification
                        .evidence
                        .contains(&"proxy_refused_tunnel:403".to_owned()),
                    "{:?}",
                    output.classification.evidence
                );
            }
            // A page that has the site's answer is the site's all the same.
            let mut answered = unanswered(Outcome::ProviderError, "navigation_failed");
            answered.status = Some(503);
            let output = whose_failure(
                Some(&meter),
                answered,
                Caller::Persona(refusing),
                &secure,
                started,
            );
            assert_eq!(output.reason.as_deref(), Some("navigation_failed"));
            // Another persona's tunnel is never this one's.
            let output = whose_failure(
                Some(&meter),
                unanswered(Outcome::ProviderError, "navigation_failed"),
                Caller::Persona(dead),
                &secure,
                started,
            );
            assert_eq!(output.reason.as_deref(), Some("navigation_failed"));
            serving.abort();
        }
    }

    fn policy(yaml: &str) -> EffectivePolicy {
        DomainPolicies::from_yaml(yaml)
            .unwrap()
            .resolve("example.org")
    }

    /// F89, F313: the recognisers go to the sidecar as the file says them,
    /// with the answer of every site; `leave` everywhere and an empty file
    /// ask nothing.
    #[test]
    fn the_consent_options_carry_the_recognisers_and_every_sites_answer() {
        use kage_browser::contract::ConsentSetting;
        use kage_core::policy::{ConsentDialogs, ConsentPolicy, DomainPolicies, SiteConsents};

        let shipped = ConsentDialogs::from_yaml(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../policies/consent-dialogs.yaml"
        )))
        .unwrap();
        let refusing = super::consent_options(&shipped, &SiteConsents::default()).unwrap();
        assert_eq!(refusing.answer, ConsentSetting::Reject);
        assert_eq!(refusing.sites.len(), 0);
        assert_eq!(refusing.look_ms, Some(0));
        assert_eq!(refusing.platforms.len(), shipped.platforms.len());
        let usercentrics = refusing
            .platforms
            .iter()
            .find(|platform| platform.id == "usercentrics")
            .unwrap();
        assert_eq!(
            usercentrics.shadow_host.as_deref(),
            Some("#usercentrics-root")
        );
        assert_eq!(
            refusing.text.as_ref().unwrap().reject,
            shipped.text.as_ref().unwrap().reject
        );
        let asked = |yaml: &str| {
            let policies = DomainPolicies::from_yaml(yaml).unwrap();
            super::consent_options(&shipped, policies.consents())
        };
        let accepting = asked("defaults:\n  consent: accept\n").unwrap();
        assert_eq!(accepting.answer, ConsentSetting::Accept);
        // One site that is answered is enough to ask, whatever holds elsewhere.
        let one = asked(
            "defaults:\n  consent: leave\ndomains:\n  a.test:\n    consent: accept\n  b.a.test:\n    consent: leave\n",
        )
        .unwrap();
        assert_eq!(one.answer, ConsentSetting::Leave);
        let sites: Vec<_> = one
            .sites
            .iter()
            .map(|site| (site.domain.as_str(), site.answer))
            .collect();
        assert_eq!(
            sites,
            [
                ("a.test", ConsentSetting::Accept),
                ("b.a.test", ConsentSetting::Leave)
            ]
        );
        assert!(asked("defaults:\n  consent: leave\n").is_none());
        assert!(
            super::consent_options(&ConsentDialogs::default(), &SiteConsents::default()).is_none()
        );
        assert_eq!(policy("").consent, ConsentPolicy::Reject);

        // The metric names only what was asked about.
        assert_eq!(super::consent_platform(&refusing, None), "none");
        assert_eq!(super::consent_platform(&refusing, Some("didomi")), "didomi");
        assert_eq!(super::consent_platform(&refusing, Some("text")), "text");
        assert_eq!(super::consent_platform(&refusing, Some("made-up")), "other");
    }

    /// The parity suite's browsers are asked about consent dialogs with
    /// what Kage sends from the shipped file
    /// (`tests/fixtures/consent/shipped.json`, the answer left out): the two
    /// stay equal. `KAGE_WRITE_FIXTURES=1` writes the file anew.
    #[test]
    fn the_parity_suites_recognisers_are_the_shipped_ones() {
        use kage_core::policy::{ConsentDialogs, SiteConsents};

        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let shipped = ConsentDialogs::from_yaml(
            &std::fs::read_to_string(root.join("policies/consent-dialogs.yaml")).unwrap(),
        )
        .unwrap();
        let mut sent = serde_json::to_value(
            super::consent_options(&shipped, &SiteConsents::default()).unwrap(),
        )
        .unwrap();
        sent.as_object_mut().unwrap().remove("answer");
        let fixture = root.join("tests/fixtures/consent/shipped.json");
        let written = format!("{}\n", serde_json::to_string_pretty(&sent).unwrap());
        if std::env::var_os("KAGE_WRITE_FIXTURES").is_some() {
            std::fs::create_dir_all(fixture.parent().unwrap()).unwrap();
            std::fs::write(&fixture, &written).unwrap();
        }
        let kept: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&fixture).unwrap()).unwrap();
        assert_eq!(
            kept, sent,
            "run with KAGE_WRITE_FIXTURES=1 to write it anew"
        );
    }

    #[test]
    fn the_sidecar_answers_a_flow_before_kage_stops_waiting_for_it() {
        // The sidecar's own number, read from its source: how much longer
        // than a flow's budget its server lets the flow run (F103).
        let app = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../sidecar/packages/server/src/app.ts");
        let source = std::fs::read_to_string(app).unwrap();
        let slack_ms: u64 = source
            .lines()
            .find_map(|line| line.strip_prefix("export const FLOW_SLACK_MS = "))
            .and_then(|rest| rest.strip_suffix(';'))
            .map(|number| number.replace('_', ""))
            .and_then(|number| number.parse().ok())
            .unwrap();
        // At least 5 s left for the typed answer and the closed context
        // before the executor gives up and a retry may find it busy.
        assert!(slack_ms > 0);
        assert!(
            Duration::from_millis(slack_ms) + Duration::from_secs(5) <= super::BROWSER_GRACE,
            "the sidecar bounds a flow {slack_ms} ms past its budget, Kage waits {:?}",
            super::BROWSER_GRACE
        );
    }

    #[test]
    fn a_browser_render_asks_for_human_behavior() {
        let browser = BrowserConfig::default();
        let seed = Seed::from_u64(5);

        let (behavior, applied) = behavior_for(&policy(""), &browser, &seed, 1.0, None);

        assert_eq!(behavior.dwell, Some(DwellMode::Human));
        assert_eq!(behavior.wander, Some(true));
        assert_eq!(behavior.seed.as_deref(), Some(seed.to_string().as_str()));
        // The address is typed.
        assert_eq!(behavior.entry, None);
        // What was asked for is what is reported, and it was the policy's.
        assert!(!applied.from_request && !applied.request_ignored);
        assert_eq!(applied.scroll_depth, behavior.scroll_depth);
        assert_eq!(applied.dwell, None);
        assert_eq!(applied.seed, seed);
        // The same seed scrolls as deep every time; other seeds cover the
        // range and never leave it.
        assert_eq!(
            behavior,
            behavior_for(&policy(""), &browser, &seed, 1.0, None).0
        );
        let depths: Vec<f64> = (0..400)
            .map(|n| {
                behavior_for(&policy(""), &browser, &Seed::from_u64(n), 1.0, None)
                    .0
                    .scroll_depth
                    .unwrap()
            })
            .collect();
        assert!(depths.iter().all(|depth| (0.6..0.9).contains(depth)));
        assert!(depths.iter().any(|depth| *depth < 0.63));
        assert!(depths.iter().any(|depth| *depth > 0.87));

        // A wish that asks for nothing is no wish.
        let (empty, applied) = behavior_for(
            &policy(""),
            &browser,
            &seed,
            1.0,
            Some(&BehaviorWish::default()),
        );
        assert_eq!(empty, behavior);
        assert!(!applied.from_request && !applied.request_ignored);
    }

    #[test]
    fn a_request_shortens_the_behavior_but_never_to_a_bare_load() {
        let browser = BrowserConfig::default();
        let seed = Seed::from_u64(11);
        let wish = BehaviorWish {
            scroll_depth: Some(0.3),
            dwell: Some(Duration::from_secs(3)),
        };

        let (behavior, applied) = behavior_for(&policy(""), &browser, &seed, 1.0, Some(&wish));

        assert_eq!(behavior.scroll_depth, Some(0.3));
        assert_eq!(behavior.dwell, Some(DwellMode::Fixed));
        // The pointer wanders whatever the request says: there is no way
        // to ask for a page nobody touches.
        assert_eq!(behavior.wander, Some(true));
        assert!(applied.from_request && !applied.request_ignored);
        let dwell = applied.dwell.unwrap();
        assert!(dwell >= Duration::from_secs(2), "{dwell:?}");

        // No scrolling is `0`, and is asked of the sidecar as no depth.
        let still = BehaviorWish {
            scroll_depth: Some(0.0),
            ..BehaviorWish::default()
        };
        let (behavior, applied) = behavior_for(&policy(""), &browser, &seed, 1.0, Some(&still));
        assert_eq!(behavior.scroll_depth, None);
        assert_eq!(applied.scroll_depth, None);
        // Only the depth was the request's: the dwell stays the persona's.
        assert_eq!(behavior.dwell, Some(DwellMode::Human));
        assert_eq!(applied.dwell, None);
        assert!(applied.from_request);
        // More than the whole page is the whole page.
        let deep = BehaviorWish {
            scroll_depth: Some(7.0),
            ..BehaviorWish::default()
        };
        assert_eq!(
            behavior_for(&policy(""), &browser, &seed, 1.0, Some(&deep))
                .0
                .scroll_depth,
            Some(1.0)
        );
    }

    #[test]
    fn a_dwell_is_drawn_around_the_median_and_never_below_the_floor() {
        let floor = Duration::from_secs(2);
        let draw = |median_ms: u64, n: u64| {
            draw_dwell(Duration::from_millis(median_ms), floor, &Seed::from_u64(n))
        };
        // The same attempt dwells as long every time.
        assert_eq!(draw(3000, 1), draw(3000, 1));

        let mut dwells: Vec<Duration> = (0..2000).map(|n| draw(3000, n)).collect();
        dwells.sort_unstable();
        assert!(dwells[0] >= floor, "{:?}", dwells[0]);
        // No pile at the floor, and no two attempts alike: a draw below
        // the floor is drawn again, not raised to it.
        let distinct: std::collections::BTreeSet<Duration> = dwells.iter().copied().collect();
        assert!(distinct.len() > 1990, "{}", distinct.len());
        let at_the_floor = dwells
            .iter()
            .filter(|dwell| **dwell < floor + Duration::from_millis(20))
            .count();
        assert!(at_the_floor < 40, "{at_the_floor}");
        let median = dwells[dwells.len() / 2];
        assert!(
            (Duration::from_millis(3000)..Duration::from_millis(3700)).contains(&median),
            "{median:?}"
        );
        let p95 = dwells[dwells.len() * 95 / 100];
        assert!(
            (Duration::from_millis(5200)..Duration::from_millis(7000)).contains(&p95),
            "{p95:?}"
        );

        // A median below the floor is the floor's; nothing is ever shorter.
        let short: Vec<Duration> = (0..500).map(|n| draw(0, n)).collect();
        assert!(short.iter().all(|dwell| *dwell >= floor));
        assert!(short.iter().any(|dwell| *dwell > Duration::from_secs(3)));
        // A very long one stays inside what the contract takes.
        let long: Vec<Duration> = (0..500).map(|n| draw(600_000, n)).collect();
        assert!(long.iter().all(|dwell| *dwell <= Duration::from_mins(2)));
    }

    #[test]
    fn a_policy_that_locks_behavior_ignores_the_request_and_says_so() {
        let browser = BrowserConfig::default();
        let seed = Seed::from_u64(3);
        let locked = policy("defaults:\n  behavior_locked: true\n  min_dwell: 5s\n");
        let wish = BehaviorWish {
            scroll_depth: Some(0.0),
            dwell: Some(Duration::from_secs(1)),
        };

        let (behavior, applied) = behavior_for(&locked, &browser, &seed, 1.0, Some(&wish));

        assert_eq!(
            behavior,
            behavior_for(&locked, &browser, &seed, 1.0, None).0
        );
        assert_eq!(behavior.dwell, Some(DwellMode::Human));
        assert!((0.6..0.9).contains(&behavior.scroll_depth.unwrap()));
        assert!(applied.request_ignored && !applied.from_request);

        // Without the lock the policy's own floor holds.
        let floored = policy("defaults:\n  min_dwell: 5s\n");
        let (_, applied) = behavior_for(&floored, &browser, &seed, 1.0, Some(&wish));
        assert!(applied.dwell.unwrap() >= Duration::from_secs(5));
        assert!(!applied.request_ignored);
    }

    #[test]
    fn every_page_is_given_a_patience_of_its_own_at_the_personas_pace() {
        let browser = BrowserConfig::default();
        let seed = Seed::from_u64(5);

        let (behavior, applied) = behavior_for(&policy(""), &browser, &seed, 1.0, None);

        // What the sidecar is asked for is what is recorded with the
        // attempt, and it is the draw of the attempt's seed: the visit
        // replays.
        let patience = applied.patience.unwrap();
        assert_eq!(
            behavior.patience_ms,
            u64::try_from(patience.as_millis()).ok()
        );
        assert_eq!(patience, browser.patience.draw(1.0, &seed));
        assert_eq!(
            applied,
            behavior_for(&policy(""), &browser, &seed, 1.0, None).1
        );
        // A slower persona has more patience with the same page.
        let slower = behavior_for(&policy(""), &browser, &seed, 1.25, None).1;
        assert!(slower.patience.unwrap() > patience);
        // It is nobody's wish: a request that asks for the whole page and
        // a short dwell has the same patience, and so has a locked policy.
        let wish = BehaviorWish {
            scroll_depth: Some(1.0),
            dwell: Some(Duration::from_secs(1)),
        };
        let wished = behavior_for(&policy(""), &browser, &seed, 1.0, Some(&wish)).1;
        assert_eq!(wished.patience, Some(patience));
        let locked = policy("defaults:\n  behavior_locked: true\n");
        let kept = behavior_for(&locked, &browser, &seed, 1.0, Some(&wish)).1;
        assert_eq!(kept.patience, Some(patience));
        // Even a page that is not scrolled has one: with it, the time to
        // reach the page bounds nothing else.
        let still = BehaviorWish {
            scroll_depth: Some(0.0),
            ..BehaviorWish::default()
        };
        let (unscrolled, _) = behavior_for(&policy(""), &browser, &seed, 1.0, Some(&still));
        assert_eq!(unscrolled.scroll_depth, None);
        assert_eq!(unscrolled.patience_ms, behavior.patience_ms);

        // Pages are not given up after the same time (two of three hundred
        // may share a millisecond by chance; there is no pile anywhere), and
        // none outside what the configuration allows.
        let mut drawn: Vec<Duration> = (0..300)
            .map(|n| {
                behavior_for(&policy(""), &browser, &Seed::from_u64(n), 1.0, None)
                    .1
                    .patience
                    .unwrap()
            })
            .collect();
        drawn.sort_unstable();
        assert!(drawn[0] > Duration::from_secs(6), "{:?}", drawn[0]);
        assert!(drawn[299] <= Duration::from_mins(4), "{:?}", drawn[299]);
        drawn.dedup();
        assert!(drawn.len() >= 297, "{}", drawn.len());
    }

    #[test]
    fn a_page_the_persona_has_been_reading_is_left_by_a_click_on_its_link() {
        let entry = entry_from(&Url::parse("https://example.org/list?page=2").unwrap(), 3);

        assert_eq!(entry.from_url, "https://example.org/list?page=2");
        assert_eq!(entry.max_backs, 3);
    }

    #[test]
    fn how_a_page_was_reached_is_what_the_browser_says_it_did() {
        let examples: serde_json::Value = serde_json::from_str(EXAMPLES_JSON).unwrap();
        let reached = |entry: serde_json::Value| {
            let mut page = examples["PageResult"][0].clone();
            page["behavior"]["entry"] = entry;
            reached_of(&serde_json::from_value::<PageResult>(page).unwrap())
        };
        let entry = |outcome: &str, backs: Option<u64>| {
            serde_json::json!({
                "outcome": outcome,
                "from_url": "https://example.org/list",
                "referer": "https://example.org/list",
                "backs": backs,
            })
        };

        // A click on the open page, and one after going back twice.
        assert_eq!(
            reached(entry("arrived", Some(0))),
            Reached::Link { backs: Some(0) }
        );
        assert_eq!(
            reached(entry("arrived", Some(2))),
            Reached::Link { backs: Some(2) }
        );
        // The page or its link was not there and the address was typed; so
        // it was where no click was asked for.
        assert_eq!(reached(entry("fell_back", None)), Reached::Typed);
        assert_eq!(reached(entry("fell_back", Some(1))), Reached::Typed);
        assert_eq!(reached(serde_json::Value::Null), Reached::Typed);
        let mut bare = examples["PageResult"][0].clone();
        bare["behavior"] = serde_json::Value::Null;
        assert_eq!(
            reached_of(&serde_json::from_value::<PageResult>(bare).unwrap()),
            Reached::Typed
        );
    }

    #[test]
    fn an_origin_is_a_scheme_a_host_and_a_port_that_is_not_the_default() {
        let origin = |text: &str| origin_of(&Url::parse(text).unwrap());

        assert_eq!(
            origin("https://shop.example/cart?x=1#top").as_deref(),
            Some("https://shop.example")
        );
        assert_eq!(
            origin("http://shop.example:8080/").as_deref(),
            Some("http://shop.example:8080")
        );
        assert_eq!(
            origin("https://shop.example:443/").as_deref(),
            Some("https://shop.example")
        );
        assert_eq!(origin("data:text/plain,hi"), None);
    }

    #[test]
    fn an_attempt_stopped_at_a_hop_names_it_and_is_not_made_again_for_it() {
        // A hop the request's rules refuse (F53): the site answered, and
        // no other persona is sent there.
        let refused = |reason: &'static str| {
            let output = PathExecutor::failed_asking(
                &HttpError::HopRefused {
                    url: "http://other.example/x".to_owned(),
                    reason,
                },
                vec![Url::parse("http://shop.kage.test/go").unwrap()],
                Vec::new(),
            );
            assert_eq!(output.final_url.as_deref(), Some("http://other.example/x"));
            assert_eq!(output.redirects, ["http://shop.kage.test/go"]);
            assert_eq!(output.courtesy, Courtesy::Answered);
            assert!(!output.classification.retryable);
            (output.outcome(), output.reason)
        };
        assert_eq!(
            refused(super::REDIRECT_DENIED),
            (Outcome::ProviderError, Some("redirect_denied".to_owned()))
        );
        assert_eq!(
            refused(super::REDIRECT_SCOUT),
            (Outcome::ProviderError, Some("redirect_scout".to_owned()))
        );
    }

    fn refusal(status: u16, headers: &[(&str, &str)]) -> Refusal {
        Refusal {
            url: Url::parse("https://api.example.org/items").unwrap(),
            status,
            headers: headers
                .iter()
                .map(|(name, value)| Header {
                    name: (*name).to_owned(),
                    value: (*value).to_owned(),
                })
                .collect(),
        }
    }

    /// A site's bot management answers a preflight as it answers a page, and
    /// a site under load does: what the persona and the site are due then
    /// does not hang on which of the two requests was refused.
    #[test]
    fn a_block_on_the_preflight_is_judged_as_one_on_the_page() {
        let signatures = SignatureSet::from_yaml(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../policies/block-signatures.yaml"
        )))
        .unwrap();
        let told = |status: u16, headers: &[(&str, &str)]| {
            let error = HttpError::CorsRefused {
                what: "the preflight",
                reason: "its status is not a success",
                answer: Box::new(refusal(status, headers)),
            };
            let answer = refusal(status, headers);
            let judged = signatures.classify(&observed_refusal(&answer));
            let page = Url::parse("https://www.example.org/moved").unwrap();
            let asked = vec![page.clone(), answer.url.clone()];
            let failed = PathExecutor::failed_asking(&error, asked, Vec::new());
            let output = refused_script(failed, answer, judged);
            assert_eq!(output.redirects, [page.to_string()]);
            assert_eq!(
                output.final_url.as_deref(),
                Some("https://api.example.org/items")
            );
            assert_eq!(output.status, Some(status));
            assert_eq!(output.headers.len(), headers.len());
            (
                output.outcome(),
                output.reason.clone(),
                output.courtesy,
                output.classification.retryable,
            )
        };
        let refused = (
            Outcome::ProviderError,
            Some("cors_refused".to_owned()),
            Courtesy::Answered,
            false,
        );
        for status in [200, 204, 302, 401, 403, 404, 405] {
            assert_eq!(told(status, &[]), refused, "{status}");
        }
        assert_eq!(told(429, &[]).0, Outcome::RateLimited);
        assert_eq!(
            told(503, &[]),
            (Outcome::ProviderError, None, Courtesy::ServerError, true)
        );
        for status in [200, 403] {
            assert_eq!(
                told(status, &[("cf-mitigated", "challenge")]).0,
                Outcome::ChallengeFailed
            );
        }
    }

    /// The site answered, and no other persona would be told otherwise.
    #[test]
    fn what_a_site_lets_no_script_do_is_not_tried_again() {
        let output = PathExecutor::http_failure(&HttpError::CorsRefused {
            what: "the preflight",
            reason: "its status is not a success",
            answer: Box::new(refusal(403, &[])),
        });
        assert_eq!(output.outcome(), Outcome::ProviderError);
        assert_eq!(output.reason.as_deref(), Some("cors_refused"));
        assert_eq!(output.courtesy, Courtesy::Answered);
        assert!(!output.classification.retryable);
    }

    #[test]
    fn a_failed_http_attempt_says_what_failed_and_whose_fault_it_was() {
        let told = |error: HttpError| {
            let output = PathExecutor::http_failure(&error);
            (
                output.outcome(),
                output.reason.clone().unwrap(),
                output.courtesy,
                output.classification.retryable,
            )
        };

        assert_eq!(
            told(HttpError::Timeout {
                stage: Stage::ReadingBody,
                after: Duration::from_secs(30),
            }),
            (
                Outcome::Timeout,
                "timeout".to_owned(),
                Courtesy::ServerError,
                true
            )
        );
        assert_eq!(
            told(HttpError::ProxyAuth),
            (
                Outcome::ProviderError,
                "proxy_failed".to_owned(),
                Courtesy::NotTheSite,
                true
            )
        );
        assert_eq!(
            told(HttpError::Connect("no tunnel")).1,
            "proxy_failed".to_owned()
        );
        // A hop to another site whose own exit cannot be had now (F166):
        // the site is not to blame, and a later attempt may find the exit.
        assert_eq!(
            told(HttpError::HopExitUnavailable {
                url: "http://other.example/x".to_owned(),
                reason: "its plain exit cannot carry traffic now".to_owned(),
            }),
            (
                Outcome::ProviderError,
                "hop_exit_unavailable".to_owned(),
                Courtesy::NotTheSite,
                true
            )
        );
        assert_eq!(
            told(HttpError::Tls("the site's certificate was refused")),
            (
                Outcome::ProviderError,
                "connection_failed".to_owned(),
                Courtesy::ServerError,
                true
            )
        );
        // What no other persona would change is not retried.
        assert_eq!(
            told(HttpError::Method("PUT".to_owned())),
            (
                Outcome::ProviderError,
                "invalid_request".to_owned(),
                Courtesy::NotTheSite,
                false
            )
        );
        assert_eq!(
            told(HttpError::TooManyRedirects {
                max: 10,
                location: "/again".to_owned(),
            }),
            (
                Outcome::ProviderError,
                "too_many_redirects".to_owned(),
                Courtesy::Answered,
                false
            )
        );
        assert_eq!(
            told(HttpError::Build("no".to_owned())).1,
            "http_client".to_owned()
        );
        // The error itself is part of the evidence.
        let output =
            PathExecutor::http_failure(&HttpError::Tls("the site's certificate was refused"));
        assert_eq!(
            output.classification.evidence,
            [
                "failure:connection_failed",
                "error:the TLS handshake with the target failed: the site's certificate was refused"
            ]
        );
    }

    /// Review of #98: a cookie jar the database could not give because it
    /// could not be reached is an attempt never made; one it refused for
    /// what it is stays the client's failure.
    #[test]
    fn a_cookie_jar_the_database_could_not_give_is_an_attempt_never_made() {
        let jar = |error: kage_store::StoreError| {
            PathExecutor::unavailable(&super::PersonaError::Http(HttpError::Cookies(
                kage_http::CookieBackendError::Store(error),
            )))
        };
        let cut = jar(kage_store::StoreError::Unreachable(Duration::from_secs(3)));
        assert_eq!(cut.reason.as_deref(), Some(super::STORE_UNAVAILABLE));
        assert_eq!(cut.courtesy, Courtesy::NotTheSite);
        let refused = jar(kage_store::StoreError::Unnamed);
        assert_eq!(refused.reason.as_deref(), Some("http_client"));
    }

    /// F366: so is one whose persona's own rows could not be read or
    /// written, wherever the manager met the database.
    #[test]
    fn a_persona_the_database_could_not_give_is_an_attempt_never_made() {
        use kage_store::StoreError;
        let of: [fn(StoreError) -> super::PersonaError; 2] =
            [super::PersonaError::Store, |error| {
                super::PersonaError::Pool(super::PoolError::Store(error))
            }];
        for of in of {
            let cut =
                PathExecutor::unavailable(&of(StoreError::Unreachable(Duration::from_secs(3))));
            assert_eq!(cut.reason.as_deref(), Some(super::STORE_UNAVAILABLE));
            assert_eq!(cut.courtesy, Courtesy::NotTheSite);
            let refused = PathExecutor::unavailable(&of(StoreError::Unnamed));
            assert_eq!(refused.reason.as_deref(), Some("persona_error"));
        }
    }

    /// F701: a selector the persona's browser takes for no CSS is the
    /// request's fault: no site was asked, and no other persona is tried.
    /// What else the sidecar would not take is its own failure, as before.
    #[test]
    fn a_selector_that_is_no_css_is_an_attempt_never_made_and_tried_no_more() {
        let refused = |message: &str| {
            PathExecutor::unavailable(&super::PersonaError::Browser(
                kage_browser::BrowserError::Refused {
                    operation: "navigate",
                    status: 400,
                    code: kage_browser::contract::ErrorCode::InvalidRequest,
                    message: message.to_owned(),
                },
            ))
        };
        let selector =
            refused("wait.selector: the browser takes \"a:visible\" for no CSS selector");
        assert_eq!(selector.reason.as_deref(), Some(super::INVALID_SELECTOR));
        assert_eq!(selector.courtesy, Courtesy::NotTheSite);
        assert!(!selector.classification.retryable);
        let other = refused("actions: at least one step");
        assert_eq!(other.reason.as_deref(), Some("sidecar_error"));
        assert!(other.classification.retryable);
    }

    /// F649: an attempt that waited in vain for the browser of the persona
    /// before is one never made: it counts against no site and no proxy.
    #[test]
    fn a_persona_whose_address_is_not_free_yet_is_an_attempt_never_made() {
        let waited = PathExecutor::unopened(&super::PersonaError::Held {
            persona: kage_core::ids::PersonaId::new(),
            held: super::Held::PersonaBusy,
        });
        assert_eq!(waited.reason.as_deref(), Some(super::CONTEXT_BUSY));
        assert_eq!(waited.courtesy, Courtesy::NotTheSite);
        assert_eq!(waited.outcome(), Outcome::ProviderError);
        assert!(waited.unopened);
    }

    #[test]
    fn a_refusal_of_the_forwarder_is_the_guards_outcome_for_the_hosts_the_attempt_went_to() {
        let examples: serde_json::Value = serde_json::from_str(EXAMPLES_JSON).unwrap();
        let mut page: PageResult =
            serde_json::from_value(examples["PageResult"][0].clone()).unwrap();
        page.url = "https://shop.example/start".to_owned();
        page.documents = Vec::new();
        page.redirects = vec![kage_browser::contract::RedirectHop {
            url: "https://shop.example/start".to_owned(),
            status: 302,
            location: Some("//Hidden.Example/x".to_owned()),
        }];
        page.final_url = "http://10.0.0.1:8091/x".to_owned();
        page.unanswered_url = Some("http://Silent.Example/next".to_owned());
        let hosts = hosts_of(&page);
        for host in [
            "shop.example",
            "hidden.example",
            "10.0.0.1",
            "silent.example",
        ] {
            assert!(hosts.iter().any(|seen| seen == host), "{host} in {hosts:?}");
        }

        let denials = Denials::default();
        let persona = Caller::Persona(kage_core::ids::PersonaId::new());
        let plain = Caller::Plain(PlainRoute::Host);
        let mark = denials.mark();
        denials.record(
            plain,
            "other.qa.test",
            "other.qa.test resolves to 10.0.0.9, in Private",
        );
        denials.record(
            persona,
            "Hidden.Example.",
            "hidden.example resolves to 10.0.0.5",
        );
        // Only the caller's own, of a host the attempt went to, after its mark.
        let found = denials.since(persona, mark, &hosts).unwrap();
        assert_eq!(found.host, "hidden.example");
        assert_eq!(denials.since(plain, mark, &hosts), None);
        assert_eq!(denials.since(persona, denials.mark(), &hosts), None);
        for _ in 0..40 {
            denials.record(persona, "filler.example", "refused");
        }
        // Only the latest are kept.
        assert_eq!(denials.since(persona, mark, &hosts), None);

        let output = denied_by_forwarder(&found);
        assert_eq!(output.outcome(), Outcome::SsrfDenied);
        assert!(!output.classification.retryable);
        assert_eq!(output.courtesy, Courtesy::NotTheSite);
        assert!(
            output
                .classification
                .evidence
                .iter()
                .any(|evidence| evidence.starts_with("refused:hidden.example (")),
            "{:?}",
            output.classification.evidence
        );
    }

    /// F88: the document kept after the verdict is the one the sidecar gives
    /// when it is asked for no more, wherever the cut falls. The sidecar's
    /// own cut is held to the same table by its tests.
    #[test]
    fn a_document_is_cut_as_the_sidecar_cuts_it() {
        #[derive(serde::Deserialize)]
        struct Row {
            what: String,
            html: String,
            kept_bytes: Vec<usize>,
        }
        let table = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/document-cuts.json"
        );
        let rows: Vec<Row> =
            serde_json::from_str(&std::fs::read_to_string(table).unwrap()).unwrap();
        assert!(rows.len() > 5);
        let examples: serde_json::Value = serde_json::from_str(EXAMPLES_JSON).unwrap();
        let page = |document: &str, truncated: bool| {
            let mut page: PageResult =
                serde_json::from_value(examples["PageResult"][0].clone()).unwrap();
            page.dom_html = Some(document.to_owned());
            page.dom_truncated = truncated;
            page
        };
        for Row {
            what,
            html,
            kept_bytes,
        } in rows
        {
            for (most, kept) in kept_bytes.iter().enumerate() {
                let expected = page(&html[..*kept], *kept < html.len());
                let limit = Some(u64::try_from(most).unwrap());
                let mut whole = page(&html, false);
                keep_only(&mut whole, limit);
                assert_eq!(whole, expected, "{what} at {most}");
                // One the sidecar had cut further on already.
                for further in &kept_bytes[most..] {
                    let mut cut = page(&html[..*further], *further < html.len());
                    keep_only(&mut cut, limit);
                    assert_eq!(cut, expected, "{what} at {most}, after {further}");
                }
            }
            let mut unbounded = page(&html, false);
            keep_only(&mut unbounded, None);
            assert_eq!(unbounded, page(&html, false), "{what}");
        }
        // The rest is let go of, not only hidden.
        let mut long = page(&"a".repeat(1_000_000), false);
        keep_only(&mut long, Some(10));
        assert!(long.dom_html.unwrap().capacity() < 1_000);
        // A page of which no document came has none to cut.
        let mut bare = page("", false);
        bare.dom_html = None;
        keep_only(&mut bare, Some(0));
        assert_eq!((bare.dom_html, bare.dom_truncated), (None, false));
    }

    /// F181 (QA round two's ssrf-07): a browser's chain one redirect longer
    /// than the limit ends as the http path's does, `provider_error`,
    /// `too_many_redirects`, not retried, with nothing kept and no final
    /// URL; a hop the guard refuses stays `ssrf_denied` at the hop.
    #[test]
    fn a_chain_too_long_is_one_outcome_at_every_level() {
        use kage_core::ssrf::SsrfPolicy;

        let examples: serde_json::Value = serde_json::from_str(EXAMPLES_JSON).unwrap();
        let mut page: PageResult =
            serde_json::from_value(examples["PageResult"][0].clone()).unwrap();
        page.url = "https://shop.example/c-0".to_owned();
        page.documents = Vec::new();
        page.redirects = (0..3)
            .map(|index| kage_browser::contract::RedirectHop {
                url: format!("https://shop.example/c-{index}"),
                status: 302,
                location: Some(format!("/c-{}", index + 1)),
            })
            .collect();
        page.final_url = "https://shop.example/c-3".to_owned();
        page.dom_html = Some("<html>the last page</html>".to_owned());
        let behavior = super::BehaviorApplied {
            from_request: false,
            request_ignored: false,
            scroll_depth: None,
            dwell: None,
            patience: None,
            seed: Seed::from_u64(7),
        };
        let policy = SsrfPolicy::default();
        assert!(kage_browser::ssrf::check_chain(&page, &policy, 3).is_ok());
        let denied = kage_browser::ssrf::check_chain(&page, &policy, 2).unwrap_err();

        let output = super::denied_hop(denied, Box::new(page.clone()), behavior.clone());
        let level0 = PathExecutor::http_failure(&HttpError::TooManyRedirects {
            max: 2,
            location: "/c-3".to_owned(),
        });
        assert_eq!(output.outcome(), Outcome::ProviderError);
        assert_eq!(output.reason.as_deref(), Some("too_many_redirects"));
        assert_eq!(output.outcome(), level0.outcome());
        assert_eq!(output.reason, level0.reason);
        assert_eq!(output.courtesy, level0.courtesy);
        assert_eq!(
            output.classification.retryable,
            level0.classification.retryable
        );
        assert_eq!(output.final_url, None);
        assert_eq!(
            output.page.as_ref().and_then(|page| page.dom_html.clone()),
            None
        );

        // A refused hop of the same chain is the guard's.
        page.redirects[1].location = Some("http://127.0.0.1/".to_owned());
        let denied = kage_browser::ssrf::check_chain(&page, &policy, 10).unwrap_err();
        let output = super::denied_hop(denied, Box::new(page), behavior);
        assert_eq!(output.outcome(), Outcome::SsrfDenied);
        assert_eq!(output.final_url.as_deref(), Some("http://127.0.0.1/"));
    }

    #[test]
    fn a_failure_can_be_made_final() {
        let output =
            AttemptOutput::failed(Outcome::ProviderError, "why", Courtesy::NotTheSite).finally();

        assert!(!output.classification.retryable);
        assert_eq!(output.outcome(), Outcome::ProviderError);
        assert_eq!(output.status, None);
        assert!(output.page.is_none() && output.fetched.is_none());
    }

    #[test]
    fn a_page_that_failed_while_its_proxy_was_not_reached_is_the_proxys_failure() {
        // F108 (sched-05): a browser told a plain http:// request that the
        // forwarder closed for want of its proxy reports navigation_failed,
        // as for a site that does not answer.
        let site_silent = || {
            AttemptOutput::failed(
                Outcome::ProviderError,
                "navigation_failed",
                Courtesy::ServerError,
            )
        };
        let blamed = blame_the_proxy(site_silent(), true);
        assert_eq!(blamed.outcome(), Outcome::ProviderError);
        assert_eq!(blamed.reason.as_deref(), Some("proxy_failed"));
        assert_eq!(blamed.courtesy, Courtesy::NotTheSite);
        assert!(blamed.classification.retryable);
        assert!(
            blamed
                .classification
                .evidence
                .contains(&"site_saw_nothing:navigation_failed".to_owned()),
            "{:?}",
            blamed.classification.evidence
        );
        // A timeout with no answer, likewise.
        let timed_out = AttemptOutput::failed(Outcome::Timeout, "timeout", Courtesy::ServerError);
        assert_eq!(
            blame_the_proxy(timed_out, true).courtesy,
            Courtesy::NotTheSite
        );

        // With the proxy relaying, the site's silence is the site's.
        let kept = blame_the_proxy(site_silent(), false);
        assert_eq!(kept.reason.as_deref(), Some("navigation_failed"));
        assert_eq!(kept.courtesy, Courtesy::ServerError);
        // An answer of the site is its own, whatever the proxy did besides.
        let mut answered = site_silent();
        answered.status = Some(503);
        assert_eq!(
            blame_the_proxy(answered, true).courtesy,
            Courtesy::ServerError
        );
        // So is anything that is no server error.
        let blocked =
            AttemptOutput::failed(Outcome::ProviderError, "aborted", Courtesy::NotTheSite);
        assert_eq!(
            blame_the_proxy(blocked, true).reason.as_deref(),
            Some("aborted")
        );
    }
}
