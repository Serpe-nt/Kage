//! A crawl being worked (spec §13, §16.6).
//!
//! The runner of a crawl holds the crawl's frontier in memory, as the
//! store has it, and writes every change through before it acts on it.
//! Its loop is the batch's: start what may start, wait, take what came
//! back. What may start is one page per visitor of a site: the page the
//! frontier names for what that visitor's tab holds, reached the way the
//! frontier says (a click on a link of a page in the tab, else a typed
//! address). The page is an item of the job from the moment it is asked
//! for, and is a fetch like any other: the scheduler paces it, keeps the
//! persona's visits, breaks and nights, and counts it for the breaker.
//!
//! With `use_sitemaps` the sitemaps of the seeds' sites are read before
//! the first page of each site, by a persona that is not the site's reader
//! (the site's scout) and never by the reader itself: a reader does not
//! ask for `/sitemap.xml`. Where the site's policy has its `robots.txt`
//! asked for, that file is read first, by the same scout, and the
//! sitemaps it names take the place of the guess. A scout is a Firefox
//! persona when one is there, because Chrome saves a gzipped sitemap as a
//! file and shows nothing of it.
//!
//! Where a site's `robots.txt` is enforced, an address the file is known
//! to disallow is never made a page of the crawl: it is left out with the
//! reason `robots_denied`, like an address the guard refuses. The first
//! page of an origin whose file is not known yet waits for it in the
//! pipeline, like any fetch.
//!
//! What a crawl keeps besides its frontier (its counters, the tab of every
//! visitor, the pages under way, its sitemaps) is stored with the job
//! after every page, so that a crawl that changes hands goes on where it
//! stands: a page that was being read is taken up again under its request.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use kage_browser::contract::{EntryOutcome, EntryStrategy, NavigationErrorCode, PageResult};
use kage_core::domain::{
    Attempt, FrontierEntry, FrontierSource, FrontierState, JobItem, JobItemState, JobState, Level,
    Render,
};
use kage_core::ids::{FrontierId, JobItemId, PersonaId, RequestId};
use kage_core::outcome::Outcome;
use kage_core::policy::RobotsMode;
use kage_core::schedule::planner::Visitors;
use kage_core::schedule::queue::Priority;
use kage_crawl::frontier::{
    Entry, EntryId, FoundLink, Frontier, Left, PageRead, Recorded, Source, State, Way,
};
use kage_crawl::scope::DenyRules;
use kage_crawl::{site, sitemap};
use kage_scheduler::{
    Arrival, AttemptOutput, CrawlReading, FetchOrder, FetchReport, Peek, Reached, RobotsRead,
    RobotsWish, SchedulerError, ScoutNeed, caught, robots,
};
use kage_store::StoreError;
use serde_json::{Map, Value, json};
use tokio::sync::OwnedSemaphorePermit;
use tokio::task::JoinSet;
use url::Url;

use super::{
    Alone, AloneWait, Ended, Ending, Hold, ItemEnd, Next, PATIENCE, PageEnd, Runner, STARVED, Told,
    Tune, WorkError, default_wait, error_of, expired, expired_in_flight, first_counted,
    holds_again, internal, is_counted, is_spent, later, page_lifts_alone, put_back, told_to,
    waits_alone,
};
use crate::error::ErrorCode;
use crate::fetch::request::{MAX_URL_BYTES, RobotsField};
use crate::fetch::result::ScrollEndField;
use crate::jobs::crawl::{
    CrawlItemView, CrawlRules, Flight, Kept, LinksView, NearDuplicateView, ReachedField,
    ScrollView, SitemapView, Slot, keep_headers_home, page_request, rules,
};
use crate::jobs::request::{Checks, JobRequest, stored_request};
use crate::resolve::guard;

/// A sitemap file that waits to be read.
const WAITING: &str = "waiting";

/// The state of a sitemap file that is listed and not asked for.
const NOT_READ: &str = "not_read";

/// What came back from the scheduler.
enum Back {
    /// A page of the crawl.
    Page {
        entry: EntryId,
        flight: Flight,
        ended: Box<Ended>,
    },
    /// A sitemap file a scout asked for.
    Sitemap {
        site: String,
        url: String,
        /// The request it was asked for with, once that counts against the
        /// key's day, and what came of it.
        end: Box<(Option<RequestId>, ItemEnd)>,
    },
    /// The `robots.txt` of a seed's origin, read for the sitemaps it
    /// names.
    Robots {
        site: String,
        url: String,
        read: Result<RobotsRead, SchedulerError>,
    },
    /// The `robots.txt` of another origin of the site, read before a
    /// sitemap there is asked for (`url`, the sitemap; crawl-03).
    RobotsFirst {
        site: String,
        url: String,
        read: Result<RobotsRead, SchedulerError>,
    },
}

/// The path of the file a site says its rules for robots in.
const ROBOTS_PATH: &str = "/robots.txt";

/// What became of an attempt to begin a page.
enum Begun {
    /// It is in the scheduler.
    Sent,
    /// The site has no page for this visitor now.
    Nothing,
    /// Every place in the scheduler is taken.
    Starved,
    /// The page is another worker's: so is the job.
    Lost,
}

/// A page that came back: its entry, who read it and on which site.
#[derive(Clone, Copy)]
struct Landed<'a> {
    entry: EntryId,
    flight: &'a Flight,
    site: &'a str,
}

/// A corrupt row of the frontier, as the store would say it.
fn corrupt(column: &'static str, reason: &str) -> WorkError {
    WorkError::Store(StoreError::Corrupt {
        table: "crawl_frontier",
        column,
        reason: reason.to_owned(),
    })
}

fn position(id: EntryId) -> u64 {
    u64::try_from(id).unwrap_or(u64::MAX)
}

fn entry_at(seq: u64) -> EntryId {
    usize::try_from(seq).unwrap_or(usize::MAX)
}

/// An entry of the frontier as the store returned it.
fn entry_of(row: &FrontierEntry) -> Result<Entry, WorkError> {
    let state = match row.state {
        FrontierState::Queued => State::Waiting,
        FrontierState::Fetching => State::Reading,
        FrontierState::Done => State::Read,
        FrontierState::Failed => State::Failed,
        FrontierState::Skipped => State::Skipped(
            row.skip_reason
                .as_deref()
                .and_then(Left::parse)
                .ok_or_else(|| corrupt("skip_reason", "not a reason this version knows"))?,
        ),
    };
    Ok(Entry {
        key: row.url_key.clone(),
        url: Url::parse(&row.url).map_err(|error| corrupt("url", &error.to_string()))?,
        site: row.site.clone(),
        depth: row.depth,
        state,
        source: match row.source {
            FrontierSource::Seed => Source::Seed,
            FrontierSource::Sitemap => Source::Sitemap,
            FrontierSource::Link => Source::Link,
        },
        found_on: row.found_on.map(entry_at),
        furniture: row.furniture,
        links: row.links.iter().copied().map(entry_at).collect(),
        text_links: usize::try_from(row.text_links).unwrap_or(usize::MAX),
        spellings: row
            .spellings
            .iter()
            .map(|(to, spelled)| {
                Url::parse(spelled)
                    .map(|spelled| (entry_at(*to), spelled))
                    .map_err(|error| corrupt("spellings", &error.to_string()))
            })
            .collect::<Result<_, _>>()?,
        final_url: row
            .final_url
            .as_deref()
            .map(Url::parse)
            .transpose()
            .map_err(|error| corrupt("final_url", &error.to_string()))?,
        left_site: row.left_site,
        content_hash: row.content_hash.clone(),
        simhash: row.simhash,
        duplicate_of: row.duplicate_of.map(entry_at),
        near_duplicate_of: row.near_duplicate_of.map(|(of, bits)| (entry_at(of), bits)),
        lastmod: row.lastmod,
    })
}

/// How a page was reached, as an item says it, and how many pages back.
fn reached_of(report: &FetchReport) -> (ReachedField, Option<u32>) {
    match report.last.as_ref().and_then(|last| last.reached) {
        Some(Reached::Link { backs: Some(0) }) => (ReachedField::Click, Some(0)),
        Some(Reached::Link { backs: Some(backs) }) => (ReachedField::BackClick, Some(backs)),
        Some(Reached::Link { backs: None }) => (ReachedField::Referer, None),
        Some(Reached::Typed) | None => (ReachedField::Typed, None),
    }
}

/// How the attempt that read a page came to it, `linked` where the crawl
/// sent it to click a link, and `file` where the browser saved a file.
fn came_of(report: &FetchReport, linked: bool, file: bool) -> Came {
    let earlier = report.attempts.split_last();
    if earlier.is_some_and(|(_, before)| tried_in_a_browser(before)) {
        return Came::Unknown;
    }
    let last = report.last.as_ref();
    let page = last.and_then(|last| last.page.as_deref());
    if !file && page.is_some_and(moved_itself_on) {
        return Came::Unknown;
    }
    let entry = page
        .and_then(|page| page.behavior.as_ref())
        .and_then(|behavior| behavior.entry.as_ref());
    let Some(entry) = entry else {
        let referred = matches!(
            last.and_then(|last| last.reached),
            Some(Reached::Link { .. })
        );
        // A click the browser answered by saving a file has no entry's
        // report: a link of the page was clicked.
        return if referred {
            Came::Referred
        } else if linked && file {
            Came::Link { backs: None }
        } else if linked && page.is_some() {
            Came::Unknown
        } else {
            Came::Typed
        };
    };
    match (entry.outcome, entry.backs) {
        (EntryOutcome::Arrived | EntryOutcome::FellBack, Some(backs)) => {
            usize::try_from(backs).map_or(Came::Unknown, |backs| Came::Link { backs: Some(backs) })
        }
        // `none` leaves only the `Referer` to the caller: the address is typed.
        (EntryOutcome::Arrived, None)
            if matches!(entry.strategy, EntryStrategy::Direct | EntryStrategy::None) =>
        {
            Came::Typed
        }
        _ => Came::Unknown,
    }
}

/// Whether the tab went from the address that was asked for to another by
/// anything but redirects: by a script, a `meta` refresh or a form, each of
/// which may have left an entry behind the page that nobody looked at. So may
/// one the sidecar cannot name. One of before contract 1.11.0 names none, and
/// nothing is known to speak of it.
fn moved_itself_on(page: &PageResult) -> bool {
    let Some(documents) = &page.documents else {
        return false;
    };
    let same = |one: &Url, other: &Url| {
        one[..url::Position::AfterQuery] == other[..url::Position::AfterQuery]
    };
    let redirected = |from: &Url, to: &Url| {
        page.redirects.iter().any(|hop| {
            let location = hop.location.as_deref().map(str::trim);
            Url::parse(&hop.url).is_ok_and(|url| {
                same(&url, from)
                    && location
                        .and_then(|location| url.join(location).ok())
                        .is_some_and(|next| same(&next, to))
            })
        })
    };
    // Chrome's own try of https, which makes no entry and is no redirect.
    let tried = |from: &Url, to: &Url| {
        let mut upgraded = from.clone();
        from.scheme() == "http" && upgraded.set_scheme("https").is_ok() && same(&upgraded, to)
    };
    let asked = Url::parse(&page.url).ok();
    // What stands before it was asked for on the way back to its link.
    let since: Option<Vec<Url>> = documents
        .iter()
        .map(|document| Url::parse(document).ok())
        .skip_while(|document| {
            let both = document.as_ref().zip(asked.as_ref());
            !both.is_some_and(|(document, asked)| same(document, asked))
        })
        .collect();
    page.documents_truncated == Some(true)
        || since.is_none_or(|since| {
            let goes_on =
                |pair: &[Url]| !redirected(&pair[0], &pair[1]) && !tried(&pair[0], &pair[1]);
            since.is_empty() || since.windows(2).any(goes_on)
        })
}

/// Whether a browser made one of the attempts: it may have moved its tab.
fn tried_in_a_browser(attempts: &[Attempt]) -> bool {
    attempts
        .iter()
        .any(|attempt| attempt.render == Render::Browser)
}

/// How the scrolling of a page a browser read ended.
fn scroll_of(page: &PageResult) -> Option<ScrollView> {
    let behavior = page.behavior.as_ref()?;
    Some(ScrollView {
        patience_ms: behavior.patience_ms,
        reached: behavior.scroll_reached,
        ended_by: behavior
            .scroll_ended_by
            .and_then(ScrollEndField::of)
            .map(|end| end.as_str().to_owned()),
    })
}

/// A page as the crawl takes it from what the pipeline read of it:
/// where it ended, what it links to and what it says. The links are the
/// browser's own when it brought them (with whether a reader can see
/// each), else those of the markup (`kage_scheduler::CrawlReading`). The
/// same for a page that was fetched now and for one whose reading was
/// stored with its result before the crawl changed hands (follow-up F49).
fn page_read(reading: Option<&CrawlReading>, asked: &Url) -> PageRead {
    let Some(reading) = reading else {
        return PageRead {
            final_url: asked.clone(),
            links: Vec::new(),
            links_truncated: false,
            text: String::new(),
        };
    };
    PageRead {
        final_url: reading
            .final_url
            .as_deref()
            .and_then(|url| Url::parse(url).ok())
            .unwrap_or_else(|| asked.clone()),
        links: reading
            .links
            .iter()
            .filter_map(|link| {
                Some(FoundLink {
                    url: Url::parse(&link.url).ok()?,
                    hidden: link.hidden,
                    furniture: link.furniture,
                })
            })
            .collect(),
        links_truncated: reading.links_truncated,
        text: reading.text.clone(),
    }
}

/// How the attempt that read a page came to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Came {
    /// Its address was typed, and the persona had gone back for no link.
    Typed,
    /// From the page its link stands on: by a click, or typed after the
    /// persona stood there and found no such link.
    Link {
        /// How many entries it went back to stand there, at most as many
        /// as the record had between them; `None` where nothing says.
        backs: Option<usize>,
    },
    /// By an http client that named the page as its `Referer`. It has no
    /// tab: the record is what its reader's would hold.
    Referred,
    /// Nothing says what the tab held: a browser had tried the page before,
    /// the page sent the tab on by itself,
    /// the persona did not find the page of the link where the record has it,
    /// or it clicked a link that led nowhere.
    Unknown,
}

/// How a page that was read came into its reader's tab.
#[derive(Debug, Clone, Copy)]
struct TabLanding {
    /// The position of the page its link stands on, when it was clicked.
    from: Option<u64>,
    /// How it was come to.
    came: Came,
    /// Whether the tab still shows what it showed: a file, or an answer
    /// with no content (204, 205).
    stays: bool,
}

/// What a reader's tab holds after a page was read, as far as it is
/// certain; where it is not, the record is empty but for the page itself
/// (F53). A persona that stood on the page of the link dropped what came
/// after that page, whether it clicked there, was given a file (F120) or
/// typed the address for want of the link; where it went back another number
/// of entries than the record has between them, the tab holds others than
/// the record says, and where nothing says how many, that page alone is
/// certain. A typed address drops nothing. A page the tab shows is
/// its latest entry, and a file or no content is none (crawl-02, the review
/// of #84). At most `back_limit` entries behind the open one are kept.
fn tab_after(tab: &mut Vec<u64>, seq: u64, landed: TabLanding, back_limit: usize) {
    let stands = landed
        .from
        .and_then(|from| tab.iter().rposition(|held| *held == from));
    match landed.came {
        Came::Typed => {}
        Came::Link { backs: Some(backs) } => {
            let there = stands.filter(|at| at + backs + 1 == tab.len());
            tab.truncate(there.map_or(0, |at| at + 1));
        }
        Came::Link { backs: None } => {
            if stands.is_none_or(|at| at + 1 != tab.len()) {
                // That page is open; what is behind it is not certain.
                tab.clear();
                tab.extend(stands.and(landed.from));
            }
        }
        Came::Referred => tab.truncate(stands.map_or(0, |at| at + 1)),
        Came::Unknown => tab.clear(),
    }
    if !landed.stays {
        tab.push(seq);
    }
    if tab.len() > back_limit.saturating_add(1) {
        let extra = tab.len() - back_limit.saturating_add(1);
        tab.drain(..extra);
    }
}

/// A page as the crawl takes it from a fetch that got it.
fn page_of(report: &FetchReport, asked: &Url) -> PageRead {
    page_read(report.reading.as_ref(), asked)
}

/// The most files of a site that are listed as `not_read`: what a site has
/// beyond `crawl.max_sitemaps` is shown up to here.
const NOT_READ_LISTED: usize = 1_000;

/// The sitemap files a crawl lists, open for more of one site. The list is
/// gone through once, when it is opened.
struct SiteFiles<'a> {
    sitemaps: &'a mut Vec<SitemapView>,
    site: &'a str,
    /// The address of every file listed, of any site.
    known: HashSet<String>,
    /// The `robots.txt` of every seed's origin, which the crawl lists by
    /// itself.
    own: HashSet<String>,
    /// How many files of the site are listed, and how many of them are the
    /// crawl's own or are not read.
    all: usize,
    robots: usize,
    not_read: usize,
}

impl<'a> SiteFiles<'a> {
    fn open(sitemaps: &'a mut Vec<SitemapView>, site: &'a str, seeds: &[Url]) -> Self {
        let mut files = Self {
            known: HashSet::with_capacity(sitemaps.len()),
            own: seeds
                .iter()
                .filter_map(|seed| seed.join(ROBOTS_PATH).ok())
                .map(String::from)
                .collect(),
            site,
            all: 0,
            robots: 0,
            not_read: 0,
            sitemaps,
        };
        for at in 0..files.sitemaps.len() {
            files.count(at);
        }
        files
    }

    /// Takes the file at a place of the list into account.
    fn count(&mut self, at: usize) {
        #[cfg(test)]
        tests::LOOKED_AT.with(|looked| looked.set(looked.get() + 1));
        let one = &self.sitemaps[at];
        if one.site == self.site {
            self.all += 1;
            self.robots += usize::from(self.own.contains(&one.url));
            self.not_read += usize::from(one.state == NOT_READ);
        }
        self.known.insert(one.url.clone());
    }

    /// How many files of the site are listed beside the crawl's own, of
    /// which a site has at most `most` too.
    fn named(&self, most: usize) -> usize {
        self.all - self.robots.min(most)
    }

    /// Lists a file of the site in a state, unless the list has it. One
    /// whose address no request can be made for is not read and not listed.
    fn add(&mut self, url: &Url, state: &str) -> bool {
        if url.as_str().len() > MAX_URL_BYTES {
            self.not_read += 1;
            return false;
        }
        if self.known.contains(url.as_str()) {
            return false;
        }
        self.sitemaps.push(SitemapView {
            site: self.site.to_owned(),
            url: url.to_string(),
            state: state.to_owned(),
            urls: 0,
        });
        self.count(self.sitemaps.len() - 1);
        true
    }

    /// Lists what an index of the site names, the first of them to be read
    /// until the site has `most` files, and says how many were listed. A
    /// sitemap of another site is that site's.
    fn add_index<'u>(&mut self, urls: impl IntoIterator<Item = &'u Url>, most: usize) -> u64 {
        let mut taken = 0;
        for url in urls {
            let state = if self.all < most {
                WAITING
            } else if self.not_read < NOT_READ_LISTED {
                NOT_READ
            } else {
                break;
            };
            if site::of(url).as_deref() == Some(self.site) && self.add(url, state) {
                taken += 1;
            }
        }
        taken
    }

    /// Lists files to be read until the site has `most` of them beside the
    /// crawl's own, and says how many were listed.
    fn add_named<'u>(&mut self, urls: impl IntoIterator<Item = &'u Url>, most: usize) -> u64 {
        let mut named = 0;
        for url in urls {
            if self.named(most) >= most {
                break;
            }
            if site::of(url).as_deref() == Some(self.site) && self.add(url, WAITING) {
                named += 1;
            }
        }
        named
    }
}

/// One crawl in the hands of its runner.
struct Crawl {
    rules: CrawlRules,
    /// The `deny` patterns, for where the redirects of its pages lead
    /// (F53).
    deny: Option<Arc<DenyRules>>,
    defaults: Option<Map<String, Value>>,
    session: Option<String>,
    /// The persona of the job's session, which reads every page.
    pinned: Option<PersonaId>,
    /// What the crawl's pages say about `robots.txt`.
    robots: RobotsWish,
    /// The level of its pages (spec §25). At 0 every page is typed and
    /// nobody is a site's visitor.
    level: Level,
    frontier: Frontier,
    /// The entries that changed and are not in the store yet.
    unsaved: Vec<EntryId>,
    /// The stored identity of every entry, by position: its id and when
    /// the crawl came to know it.
    known: Vec<(FrontierId, DateTime<Utc>)>,
    /// The item of every page that was asked for.
    items: HashMap<EntryId, JobItemId>,
    /// When each page was read.
    read_at: HashMap<EntryId, DateTime<Utc>>,
    kept: Kept,
    /// Pages whose item goes into the scheduler again: what was deferred,
    /// and what was under way when the crawl changed hands.
    again: BTreeMap<String, VecDeque<(JobItem, EntryId)>>,
    /// Sites left alone until a moment, and what they wait for.
    held: HashMap<String, Hold>,
    /// Pages of `again` that wait by themselves: their site's other pages
    /// go on meanwhile (F240).
    alone: Alone,
    /// What the pages that were put off were told, until each comes back
    /// from being sent again (F268).
    told: Told,
    /// The visitors that are reading a page: a site and a place.
    busy: HashSet<(String, usize)>,
    /// The sites a scout is reading a sitemap of.
    scouting: HashSet<String>,
    /// The origins whose `robots.txt` was read for a sitemap there, so
    /// that a file that cannot be kept is not read without end.
    read_first: HashSet<String>,
}

impl Crawl {
    /// The crawl of a job as it stands in the store.
    async fn restore(runner: &Runner) -> Result<Result<Self, String>, WorkError> {
        let job = runner.job.id;
        let state = &runner.work.state;
        let Ok(JobRequest::Crawl(request)) = stored_request(&runner.job.spec) else {
            return Ok(Err(ErrorCode::ValidationFailed.as_str().to_owned()));
        };
        let policies = state.policies().current();
        let checks = Checks {
            config: state.config(),
            policies: &policies,
            resolver: state.resolver(),
            key: runner.work.key.id,
        };
        let rules = match rules(&request, checks) {
            Ok(rules) => rules,
            Err(error) => return Ok(Err(error.code().as_str().to_owned())),
        };
        let kept = Kept::read(runner.store().jobs().crawl(job).await?);
        let rows = runner.store().crawl_frontier().all(job).await?;
        let mut entries = Vec::with_capacity(rows.len());
        let mut known = Vec::with_capacity(rows.len());
        let mut items = HashMap::new();
        let mut read_at = HashMap::new();
        for (id, row) in rows.iter().enumerate() {
            if row.seq != position(id) {
                return Err(corrupt("seq", "the positions of a crawl have a gap"));
            }
            entries.push(entry_of(row)?);
            known.push((row.id, row.created_at));
            if let Some(item) = row.item_id {
                items.insert(id, item);
            }
            if let Some(at) = row.fetched_at {
                read_at.insert(id, at);
            }
        }
        // Pages asked of the sites so far: what is being read, was read,
        // or failed.
        let begun = entries
            .iter()
            .filter(|entry| matches!(entry.state, State::Reading | State::Read | State::Failed))
            .count();
        let frontier = Frontier::restore(
            rules.scope.clone(),
            rules.limits,
            rules.normalize.clone(),
            entries,
            u32::try_from(begun).unwrap_or(u32::MAX),
            kept.progress.dropped,
        );
        let pinned = match &runner.work.session {
            Some(session) => runner
                .work
                .engine
                .personas
                .sessions()
                .resolve(runner.work.key.id, session)
                .await
                .ok()
                .flatten()
                .map(|found| found.persona.id),
            None => None,
        };
        let robots = request
            .defaults
            .as_ref()
            .and_then(|defaults| defaults.get("robots"))
            .and_then(|wish| serde_json::from_value::<RobotsField>(wish.clone()).ok())
            .map_or(RobotsWish::Policy, RobotsWish::from);
        // A crawl of 1.x names none: its pages are refused when they are
        // planned, with `level_required`.
        let level = request
            .defaults
            .as_ref()
            .and_then(|defaults| defaults.get("level"))
            .and_then(Value::as_u64)
            .and_then(Level::from_number)
            .unwrap_or(Level::Human);
        Ok(Ok(Self {
            deny: rules.scope.deny_rules(&rules.normalize).map(Arc::new),
            rules,
            defaults: request.defaults.clone(),
            session: request.session_id.clone(),
            pinned,
            robots,
            level,
            frontier,
            unsaved: Vec::new(),
            known,
            items,
            read_at,
            kept,
            again: BTreeMap::new(),
            held: HashMap::new(),
            alone: HashMap::new(),
            told: HashMap::new(),
            busy: HashSet::new(),
            scouting: HashSet::new(),
            read_first: HashSet::new(),
        }))
    }

    /// An entry as the store takes it.
    fn row(&self, runner: &Runner, id: EntryId) -> Option<FrontierEntry> {
        let entry = self.frontier.entry(id)?;
        let (identity, created_at) = *self.known.get(id)?;
        let (state, skip_reason) = match entry.state {
            State::Waiting => (FrontierState::Queued, None),
            State::Reading => (FrontierState::Fetching, None),
            State::Read => (FrontierState::Done, None),
            State::Failed => (FrontierState::Failed, None),
            State::Skipped(left) => (FrontierState::Skipped, Some(left.as_str().to_owned())),
        };
        Some(FrontierEntry {
            id: identity,
            job_id: runner.job.id,
            seq: position(id),
            url: entry.url.to_string(),
            url_key: entry.key.clone(),
            site: entry.site.clone(),
            depth: entry.depth,
            state,
            skip_reason,
            source: match entry.source {
                Source::Seed => FrontierSource::Seed,
                Source::Sitemap => FrontierSource::Sitemap,
                Source::Link => FrontierSource::Link,
            },
            found_on: entry.found_on.map(position),
            discovered_from: entry.found_on.and_then(|on| self.shown(on)),
            furniture: entry.furniture,
            links: entry.links.iter().copied().map(position).collect(),
            text_links: u32::try_from(entry.text_links).unwrap_or(u32::MAX),
            spellings: entry
                .spellings
                .iter()
                .map(|(to, spelled)| (position(*to), spelled.to_string()))
                .collect(),
            final_url: entry.final_url.as_ref().map(Url::to_string),
            left_site: entry.left_site,
            content_hash: entry.content_hash.clone(),
            simhash: entry.simhash,
            duplicate_of: entry.duplicate_of.map(position),
            near_duplicate_of: entry
                .near_duplicate_of
                .map(|(of, bits)| (position(of), bits)),
            lastmod: entry.lastmod,
            item_id: self.items.get(&id).copied(),
            created_at,
            fetched_at: self.read_at.get(&id).copied(),
        })
    }

    /// The address an item names another page of the crawl by: the one
    /// the page was read at when that is the same page under another
    /// spelling (it is what that page's own item is listed under), else
    /// the one the crawl first met. The end of a redirect is another page.
    fn shown(&self, id: EntryId) -> Option<String> {
        let entry = self.frontier.entry(id)?;
        let read_at = entry.final_url.as_ref().filter(|landed| {
            kage_core::urlnorm::normalize(landed, &self.rules.normalize).as_str() == entry.key
        });
        Some(read_at.unwrap_or(&entry.url).to_string())
    }

    /// The address a browser shows for a page that was read: where it
    /// ended.
    fn open_at(&self, id: EntryId) -> Option<Url> {
        let entry = self.frontier.entry(id)?;
        Some(entry.final_url.clone().unwrap_or_else(|| entry.url.clone()))
    }

    /// Writes what changed: the entries, then what the crawl keeps and
    /// shows. Counts what was newly skipped and newly found repeated.
    async fn persist(&mut self, runner: &Runner) -> Result<(), WorkError> {
        let now = crate::stored(runner.now());
        while self.known.len() < self.frontier.entries().len() {
            self.known.push((FrontierId::new(), now));
        }
        // Those of a write that failed go with the next one (F416).
        self.unsaved.extend(self.frontier.take_changed());
        self.unsaved.sort_unstable();
        self.unsaved.dedup();
        let rows: Vec<FrontierEntry> = self
            .unsaved
            .iter()
            .filter_map(|id| self.row(runner, *id))
            .collect();
        runner
            .store()
            .crawl_frontier()
            .save(runner.lease(), &rows)
            .await?;
        self.unsaved.clear();
        let counts = self.frontier.counts();
        for (reason, count) in &counts.skipped {
            let before = self
                .kept
                .progress
                .skipped
                .get(*reason)
                .copied()
                .unwrap_or(0);
            if *count > before {
                metrics::counter!("kage_crawl_skipped_total", "reason" => *reason)
                    .increment(*count - before);
            }
        }
        for (kind, count, before) in [
            ("exact", counts.duplicates, self.kept.progress.duplicates),
            (
                "near",
                counts.near_duplicates,
                self.kept.progress.near_duplicates,
            ),
        ] {
            if count > before {
                metrics::counter!("kage_crawl_duplicates_total", "kind" => kind)
                    .increment(count - before);
            }
        }
        // A page that waits to go into the scheduler again (its site or its
        // visitor holds it) is not being read, and nothing was asked of the
        // site for it yet (F139).
        let again = self.again.values().map(VecDeque::len).sum::<usize>();
        self.kept
            .progress
            .count(&counts, u64::try_from(again).unwrap_or(u64::MAX));
        self.kept.progress.max_pages = self.rules.limits.max_pages;
        self.kept.progress.max_depth = self.rules.scope.max_depth();
        let kept = serde_json::to_value(&self.kept).unwrap_or(Value::Null);
        runner
            .store()
            .jobs()
            .set_crawl(runner.lease(), &kept)
            .await?;
        Ok(())
    }

    /// The seeds, once, and the sitemaps of their sites when the crawl
    /// reads them.
    async fn seed(&mut self, runner: &Runner) -> Result<(), WorkError> {
        if self.kept.seeded {
            return Ok(());
        }
        let most =
            usize::try_from(runner.work.state.config().crawl.max_sitemaps).unwrap_or(usize::MAX);
        for seed in &self.rules.seeds.clone() {
            self.frontier.add_seed(seed);
            let (Some(site), true) = (site::of(seed), self.rules.use_sitemaps) else {
                continue;
            };
            // Where the site's robots.txt is asked for, it is read first:
            // the sitemaps it names take the place of the guess.
            let first = if self.robots_mode(runner, seed) == RobotsMode::Ignore {
                "/sitemap.xml"
            } else {
                ROBOTS_PATH
            };
            let Ok(file) = seed.join(first) else {
                continue;
            };
            let sitemaps = &mut self.kept.progress.sitemaps;
            let known = sitemaps.iter().any(|one| one.url == file.as_str());
            let of_site = sitemaps.iter().filter(|one| one.site == site).count();
            if !known && of_site < most {
                sitemaps.push(SitemapView {
                    site,
                    url: file.to_string(),
                    state: WAITING.to_owned(),
                    urls: 0,
                });
            }
        }
        self.kept.seeded = true;
        self.persist(runner).await
    }

    /// Takes up what was under way when the crawl changed hands: an open
    /// item goes into the scheduler again under its request; an item
    /// whose page is recorded is ended as the page ended; a page that was
    /// claimed and never asked for waits again.
    async fn resume(&mut self, runner: &Runner) -> Result<(), WorkError> {
        self.told = runner.store().job_items().waits(runner.job.id).await?;
        let now = runner.waits_at();
        let mut open: HashMap<JobItemId, JobItem> = runner
            .store()
            .job_items()
            .open(runner.job.id)
            .await?
            .into_iter()
            .map(|item| (item.id, item))
            .collect();
        let by_item: HashMap<JobItemId, EntryId> = self
            .items
            .iter()
            .map(|(entry, item)| (*item, *entry))
            .collect();
        let reading: Vec<EntryId> = self
            .frontier
            .entries()
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.state == State::Reading)
            .map(|(id, _)| id)
            .collect();
        for id in reading {
            let item = self.items.get(&id).and_then(|item| open.remove(item));
            let Some(mut item) = item else {
                // Claimed, and the worker went away before it was asked
                // for: nobody reads it.
                self.items.remove(&id);
                self.kept.flights.remove(&position(id));
                self.frontier.put_back(id);
                continue;
            };
            headers_home(&mut item, &self.rules.seeds);
            let site = self
                .frontier
                .entry(id)
                .map(|entry| entry.site.clone())
                .unwrap_or_default();
            if item.not_before.is_none() {
                // It was under way: what the tab of its place holds is not
                // known. (One that was put off left the record right, F53.)
                let place = self.slot_of(id);
                self.slot(&site, place).tab.clear();
            }
            if let Some(until) = item.not_before {
                // What it was told, else what its job was (F268).
                let reason = self
                    .told
                    .get(&item.id)
                    .or(runner.job.paused_reason.as_ref())
                    .map_or_else(|| "waiting".to_owned(), String::clone);
                // A page a persona tried before may have waited for what
                // is its own: it waits by itself again, and the site's
                // next page is asked, and told so when the site waits
                // too (F240).
                let attempts = if until > now {
                    runner.work.attempts_of(item.request_id).await?
                } else {
                    Vec::new()
                };
                match AloneWait::of(reason.clone(), &attempts) {
                    Some(wait) => {
                        self.alone.insert(item.id, wait);
                    }
                    None => {
                        holds_again(&mut self.held, &site, (until, reason), now);
                    }
                }
            }
            self.again.entry(site).or_default().push_back((item, id));
        }
        // The pages to send again go in the job's order: `put_back` keeps
        // to it (review of #109).
        for queue in self.again.values_mut() {
            queue.make_contiguous().sort_by_key(|(item, _)| item.seq);
        }
        // What is left has a page that is recorded already, or none.
        for (id, mut item) in open {
            let entry = by_item.get(&id).copied();
            let state = entry
                .and_then(|entry| self.frontier.entry(entry))
                .map(|entry| entry.state);
            let read = state == Some(State::Read);
            let earlier = runner.work.earlier(item.request_id).await?;
            if let Some(entry) = entry.filter(|_| read || state == Some(State::Failed)) {
                // As when it is ended with its page (F416).
                forget_reading(runner, &item).await;
                item.output = Some(self.view(entry, None, None, None).stored());
            }
            // As its result says: an answer that is no page of the crawl is
            // stored like any other (F393).
            if let Err(ItemEnd::Stored {
                outcome, reason, ..
            }) = earlier
            {
                runner
                    .finish_stored(item, outcome, reason.as_deref())
                    .await?;
                continue;
            }
            if read {
                let state = JobItemState::Succeeded;
                runner.finish_item(item, state, None, None).await?;
            } else {
                // Its request, when it could not be ended with the page,
                // ends now (F394).
                let end = (JobItemState::Failed, None);
                let said = kage_scheduler::INTERRUPTED.to_owned();
                runner.give_up(item, end, said, Next::Ends).await?;
            }
        }
        self.persist(runner).await
    }

    /// When the first page that waits by itself may be sent, on a site
    /// that is not held otherwise, or only because its key's day is spent
    /// (F268), and what it waits for.
    fn alone_until(&self, now: DateTime<Utc>) -> Option<(DateTime<Utc>, &str)> {
        let mut first: Option<(DateTime<Utc>, &str)> = None;
        for (site, queue) in &self.again {
            let items = queue.iter().map(|(item, _)| item);
            let next = match self.held.get(site) {
                Some(hold) if is_spent(hold) => first_counted(&self.told, items, now),
                Some(_) => None,
                None => items
                    .filter(|item| waits_alone(&self.alone, item, now))
                    .filter_map(|item| {
                        Some((item.not_before?, self.alone.get(&item.id)?.reason.as_str()))
                    })
                    .min_by_key(|(until, _)| *until),
            };
            first = first
                .into_iter()
                .chain(next)
                .min_by_key(|(until, _)| *until);
        }
        first
    }

    /// The visitors of a site: as many places as the crawl has visitors.
    fn slots(&mut self, site: &str) -> &mut Vec<Slot> {
        let most = usize::try_from(self.rules.visitors.max(1)).unwrap_or(1);
        let slots = self.kept.slots.entry(site.to_owned()).or_default();
        slots.resize_with(most, Slot::default);
        slots
    }

    /// The visitor of a site in a place.
    fn slot(&mut self, site: &str, place: usize) -> &mut Slot {
        let slots = self.slots(site);
        let place = place.min(slots.len().saturating_sub(1));
        &mut slots[place]
    }

    /// Whether a sitemap of the site is still to be read: its pages wait
    /// for what the sitemaps name.
    fn sitemaps_open(&self, site: &str) -> bool {
        self.scouting.contains(site)
            || self
                .kept
                .progress
                .sitemaps
                .iter()
                .any(|one| one.site == site && one.state == WAITING)
    }

    /// Whether anything of the crawl is left to start.
    fn has_work(&self) -> bool {
        self.again.values().any(|queue| !queue.is_empty())
            || self
                .kept
                .progress
                .sitemaps
                .iter()
                .any(|one| one.state == WAITING)
            || (self.frontier.may_begin() && !self.frontier.sites_waiting().is_empty())
    }

    /// The place a page is read in.
    fn slot_of(&self, entry: EntryId) -> usize {
        self.kept
            .flights
            .get(&position(entry))
            .map_or(0, |flight| flight.slot)
    }

    /// The place a page is read in, and what it is reached from.
    fn flight_of(&self, entry: EntryId) -> Flight {
        let kept = self.kept.flights.get(&position(entry)).cloned();
        kept.unwrap_or(Flight {
            slot: 0,
            from: None,
        })
    }

    /// The personas that may not read a page of a site in a place: the
    /// scouts, and the site's other visitors.
    fn excluded(&self, site: &str, slot: usize, own_scout: bool) -> Vec<PersonaId> {
        // A reader that is its own scout is kept from nothing for it.
        let mut excluded: Vec<PersonaId> = if own_scout {
            Vec::new()
        } else {
            self.kept.scouts.values().flatten().copied().collect()
        };
        if let Some(slots) = self.kept.slots.get(site) {
            for (place, other) in slots.iter().enumerate() {
                if place != slot
                    && let Some(persona) = other.persona
                {
                    excluded.push(persona);
                }
            }
        }
        excluded.sort_unstable();
        excluded.dedup();
        excluded
    }

    /// Settles how a page is arrived at before it is sent: a page whose
    /// link stands some entries back in its reader's tab is arrived at
    /// another way when one of the entries on the way there may not be
    /// asked for. Each entry the reader goes back over is loaded anew where
    /// the browser kept no page for it, at the address it showed last, which
    /// a script may have written there (F53): the tab's record is dropped,
    /// and the address is typed. So it is where the record holds the page no
    /// more.
    async fn settle_arrival(
        &mut self,
        runner: &Runner,
        site: &str,
        seq: u64,
    ) -> Result<(), WorkError> {
        let Some((slot, from)) = self
            .kept
            .flights
            .get(&seq)
            .and_then(|flight| Some((flight.slot, flight.from?)))
        else {
            return Ok(());
        };
        let tab = self.slot(site, slot).tab.clone();
        let Some(at) = tab.iter().rposition(|held| *held == from) else {
            self.type_instead(seq);
            return Ok(());
        };
        // The open page itself is not loaded again.
        let gone_back_over = tab.iter().take(tab.len().saturating_sub(1)).skip(at);
        let addresses: Vec<Url> = gone_back_over
            .filter_map(|seq| self.open_at(entry_at(*seq)))
            .collect();
        for url in addresses {
            if !self.may_be_asked(runner, &url).await? {
                tracing::debug!(
                    job = %runner.job.id,
                    "a page of a crawl is not gone back to: its tab would ask for an address that \
                     deny or robots.txt names"
                );
                self.slot(site, slot).tab.clear();
                self.type_instead(seq);
                break;
            }
        }
        Ok(())
    }

    /// Makes a page one whose address is typed.
    fn type_instead(&mut self, seq: u64) {
        if let Some(flight) = self.kept.flights.get_mut(&seq) {
            flight.from = None;
        }
    }

    /// Whether nothing known speaks against asking for `url`: the crawl's
    /// `deny`, and the enforced `robots.txt` of its site.
    async fn may_be_asked(&self, runner: &Runner, url: &Url) -> Result<bool, WorkError> {
        if self.deny.as_ref().is_some_and(|deny| deny.names(url)) {
            return Ok(false);
        }
        let pipeline = &runner.work.engine.pipeline;
        Ok(pipeline.robots_peek(url, self.robots).await? == Peek::Go)
    }

    /// Hands a page to the scheduler.
    fn send(
        &mut self,
        runner: &Runner,
        set: &mut JoinSet<Back>,
        item: JobItem,
        entry: EntryId,
        place: OwnedSemaphorePermit,
    ) {
        let flight = self.flight_of(entry);
        let site = self
            .frontier
            .entry(entry)
            .map(|entry| entry.site.clone())
            .unwrap_or_default();
        // The page of the link is as many entries back as the tab's record
        // says, and the persona goes no further to look for it: what stands
        // behind it was not looked at (F53).
        let backs = flight.from.and_then(|from| {
            let tab = &self.kept.slots.get(&site)?.get(flight.slot)?.tab;
            let at = tab.iter().rposition(|held| *held == from)?;
            u32::try_from(tab.len() - at - 1).ok()
        });
        // A plain client has no tab to click from: every page is typed.
        let arrival = flight
            .from
            .filter(|_| self.level != Level::Plain)
            .and_then(|from| self.open_at(entry_at(from)))
            .zip(backs)
            .map_or(Arrival::Typed, |(from, max_backs)| Arrival::Link {
                from,
                max_backs,
            });
        let tune = Tune {
            arrival: Some(arrival),
            exclude: self.excluded(&site, flight.slot, runner.work.engine.pipeline.own_scout()),
            deny: self.deny.clone(),
            links: true,
            page: true,
        };
        // The page is its visitor's: the persona of its place once the
        // crawl has one there, and nobody else while that one can go on.
        let visitors = (self.session.is_none() && self.level != Level::Plain).then(|| Visitors {
            known: self
                .kept
                .slots
                .get(&site)
                .and_then(|slots| slots.get(flight.slot))
                .and_then(|slot| slot.persona)
                .into_iter()
                .collect(),
            max: 1,
        });
        self.busy.insert((site.clone(), flight.slot));
        let work = runner.work.clone();
        let stop = runner.stop.subscribe();
        set.spawn(async move {
            let ended = Box::pin(work.item(item, site, visitors, stop, place, tune)).await;
            Back::Page {
                entry,
                flight,
                ended: Box::new(ended),
            }
        });
    }

    /// The request of a page of the crawl.
    fn request_of(&self, url: &Url) -> Value {
        page_request(
            self.defaults.as_ref(),
            url,
            &self.rules.seeds,
            self.session.as_deref(),
        )
    }

    /// Begins the next page of a site for the visitor in a place: picks
    /// it, makes it the job's item and hands it to the scheduler.
    async fn begin_page(
        &mut self,
        runner: &Runner,
        set: &mut JoinSet<Back>,
        site: &str,
        slot: usize,
    ) -> Result<Begun, WorkError> {
        let ssrf = runner.work.state.config().security.ssrf();
        let tab: Vec<EntryId> = self
            .slot(site, slot)
            .tab
            .iter()
            .copied()
            .map(entry_at)
            .collect();
        // A page the guard refuses is left out and the next one looked
        // at: nothing is asked of an address that leads into a private
        // network.
        let (pick, url) = loop {
            let Some(pick) = self.frontier.next(site, &tab) else {
                return Ok(Begun::Nothing);
            };
            // The address as the page whose link is followed has it.
            let url = pick.url.clone();
            // An address no request can be made for is no page of the
            // crawl: no item, no page of the budget, counted as skipped
            // (F139: it failed `invalid_url` and took a page of
            // `max_pages` without one request).
            if url.as_str().len() > MAX_URL_BYTES {
                self.frontier.unrequestable(pick.entry);
                self.persist(runner).await?;
                continue;
            }
            if guard(&url, ssrf, runner.work.state.resolver())
                .await
                .is_err()
            {
                self.frontier.refuse(pick.entry);
                self.persist(runner).await?;
                continue;
            }
            // What the site's enforced robots.txt is known to disallow is
            // left out the same way: no item, no request, no page of the
            // budget.
            let peek = runner
                .work
                .engine
                .pipeline
                .robots_peek(&url, self.robots)
                .await?;
            if let Peek::Denied(verdict) = peek {
                tracing::debug!(
                    job = %runner.job.id,
                    origin = kage_scheduler::robots::origin_of(&url),
                    rule = verdict.matched_rule.as_deref(),
                    "a page of a crawl is disallowed by robots.txt"
                );
                self.frontier.disallow(pick.entry);
                self.persist(runner).await?;
                continue;
            }
            break (pick, url);
        };
        let Ok(place) = Arc::clone(&runner.hub().in_flight).try_acquire_owned() else {
            return Ok(Begun::Starved);
        };
        let seq = position(pick.entry);
        let item = JobItem {
            id: JobItemId::new(),
            job_id: runner.job.id,
            seq: 0,
            state: JobItemState::Queued,
            input: self.request_of(&url),
            site: Some(site.to_owned()),
            request_id: None,
            outcome: None,
            output: None,
            error: None,
            not_before: None,
            claims: 0,
            created_at: crate::stored(runner.now()),
            started_at: None,
            finished_at: None,
        };
        // The entry is the item's before the item is the job's: whatever
        // happens between the two, no page is asked for twice and none is
        // counted that was not asked for.
        if !runner
            .store()
            .crawl_frontier()
            .claim(runner.lease(), seq, item.id)
            .await?
        {
            tracing::warn!(job = %runner.job.id, seq, "a page of a crawl is another worker's");
            return Ok(Begun::Lost);
        }
        self.frontier.begin(pick.entry);
        self.items.insert(pick.entry, item.id);
        let from = match &pick.way {
            Way::Typed => None,
            Way::Link { backs, .. } => usize::try_from(*backs)
                .ok()
                .and_then(|backs| tab.len().checked_sub(backs + 1))
                .and_then(|at| tab.get(at))
                .copied()
                .map(position),
        };
        self.kept.flights.insert(seq, Flight { slot, from });
        self.settle_arrival(runner, site, seq).await?;
        let at = runner
            .store()
            .job_items()
            .append(runner.lease(), &item)
            .await?;
        self.persist(runner).await?;
        let item = JobItem { seq: at, ..item };
        self.send(runner, set, item, pick.entry, place);
        Ok(Begun::Sent)
    }

    /// Starts the pages that may start: per site and visitor one, the
    /// deferred ones first. Returns whether a page could not start because
    /// every place in the scheduler is taken, and `None` when a page turned
    /// out to be another worker's: the job is not this runner's any more.
    async fn start_pages(
        &mut self,
        runner: &Runner,
        set: &mut JoinSet<Back>,
        now: DateTime<Utc>,
    ) -> Result<Option<bool>, WorkError> {
        let mut sites: Vec<String> = self.again.keys().cloned().collect();
        for site in self.frontier.sites_waiting() {
            if !sites.contains(&site) {
                sites.push(site);
            }
        }
        for site in sites {
            let waits = self.held.get(&site).filter(|(until, _)| *until > now);
            if waits.is_some_and(|wait| !is_spent(wait)) {
                continue;
            }
            // The key's day is spent: only a page it was counted on goes
            // (F268).
            let spent = waits.is_some();
            // What was sent before goes first, into its own place; a page
            // that waits by itself is passed over until its time (F240).
            // A page to send again whose place is busy waits for it; the
            // other places' pages go, and the fresh pages of the places
            // that are free below (review of #109).
            let mut busy: HashSet<usize> = self
                .busy
                .iter()
                .filter(|(other, _)| *other == site)
                .map(|(_, slot)| *slot)
                .collect();
            while let Some(at) = self.again.get(&site).and_then(|queue| {
                next_to_send(queue, &self.alone, now, |item, entry| {
                    !busy.contains(&self.slot_of(entry)) && (!spent || is_counted(item, now))
                })
            }) {
                let Ok(place) = Arc::clone(&runner.hub().in_flight).try_acquire_owned() else {
                    return Ok(Some(true));
                };
                let Some((item, entry)) =
                    self.again.get_mut(&site).and_then(|queue| queue.remove(at))
                else {
                    break;
                };
                self.alone.remove(&item.id);
                if !spent {
                    self.held.remove(&site);
                }
                busy.insert(self.slot_of(entry));
                self.settle_arrival(runner, &site, position(entry)).await?;
                self.send(runner, set, item, entry, place);
            }
            if spent || self.sitemaps_open(&site) {
                continue;
            }
            let places = self.slots(&site).len();
            for slot in 0..places {
                if self.busy.contains(&(site.clone(), slot)) {
                    continue;
                }
                match self.begin_page(runner, set, &site, slot).await? {
                    Begun::Sent => {}
                    Begun::Nothing => break,
                    Begun::Starved => return Ok(Some(true)),
                    Begun::Lost => return Ok(None),
                }
            }
        }
        Ok(Some(false))
    }

    // --- sitemaps --------------------------------------------------------

    /// What applies to the `robots.txt` of an address's site for this
    /// crawl: its policy's mode, as far as the crawl's wish may move it. A
    /// wish the policy does not allow asks nobody.
    fn robots_mode(&self, runner: &Runner, url: &Url) -> RobotsMode {
        let host = url.host_str().unwrap_or_default();
        let policy = runner.work.state.policies().current().domains.resolve(host);
        robots::mode(policy.robots, self.robots).unwrap_or(RobotsMode::Ignore)
    }

    /// Who the crawl needs a site's scout not to be, and how many readers
    /// the site has to keep: the personas that read the site for the
    /// crawl, and as many as it has visitors.
    fn scout_need(&self, site: &str, patience: Duration) -> ScoutNeed {
        let mut readers: Vec<PersonaId> = self
            .kept
            .slots
            .get(site)
            .into_iter()
            .flatten()
            .filter_map(|slot| slot.persona)
            .collect();
        readers.extend(self.pinned);
        ScoutNeed {
            readers,
            // A session's persona reads whatever else happens.
            readers_needed: if self.pinned.is_some() {
                0
            } else {
                usize::try_from(self.rules.visitors.max(1)).unwrap_or(1)
            },
            priority: Priority::Job,
            patience: Some(patience),
            level: self.level,
        }
    }

    /// Whether the site's `robots.txt`, enforced, disallows a sitemap: the
    /// guess `/sitemap.xml`, or a file a `Sitemap:` line or an index names
    /// alike. It is then not asked for, and listed `robots_denied` (F119).
    /// The file is known by then: it is read before any sitemap, the seed's
    /// origin's for the sitemaps it names, another origin's before a
    /// sitemap there ([`Crawl::start_sitemaps`], crawl-03).
    async fn robots_denies(
        &mut self,
        runner: &Runner,
        url: &Url,
        file: &str,
    ) -> Result<bool, WorkError> {
        let peek = runner
            .work
            .engine
            .pipeline
            .robots_peek(url, self.robots)
            .await?;
        if !matches!(peek, Peek::Denied(_)) {
            return Ok(false);
        }
        self.note_sitemap(file, "robots_denied", 0);
        self.persist(runner).await?;
        Ok(true)
    }

    /// Sends a scout for the next sitemap of every site that has one
    /// waiting and nobody reading. Returns whether one could not start
    /// because every place in the scheduler is taken.
    #[allow(clippy::too_many_lines)] // Every file a crawl asks for, one check after the other.
    async fn start_sitemaps(
        &mut self,
        runner: &Runner,
        set: &mut JoinSet<Back>,
        now: DateTime<Utc>,
    ) -> Result<bool, WorkError> {
        let waiting: Vec<(String, String)> = self
            .kept
            .progress
            .sitemaps
            .iter()
            .filter(|one| one.state == WAITING)
            .map(|one| (one.site.clone(), one.url.clone()))
            .collect();
        for (site, file) in waiting {
            if self.scouting.contains(&site)
                || self.held.get(&site).is_some_and(|(until, _)| *until > now)
            {
                continue;
            }
            let Ok(url) = Url::parse(&file) else {
                self.note_sitemap(&file, "failed", 0);
                continue;
            };
            let need = self.scout_need(&site, runner.work.patience());
            if url.path() == ROBOTS_PATH {
                // The site's robots.txt, for the sitemaps it names: asked
                // for by the site's scout when it is not known yet.
                let Ok(place) = Arc::clone(&runner.hub().in_flight).try_acquire_owned() else {
                    return Ok(true);
                };
                self.scouting.insert(site.clone());
                self.held.remove(&site);
                let pipeline = runner.work.engine.pipeline.clone();
                let stop = runner.stop.subscribe();
                let wish = self.robots;
                set.spawn(async move {
                    let _place = place;
                    let read = caught(pipeline.robots_read(&url, wish, need, stop)).await;
                    Back::Robots {
                        site,
                        url: file,
                        read: read.and_then(|read| read),
                    }
                });
                continue;
            }
            let origin = kage_scheduler::robots::origin_of(&url);
            if origin
                .as_ref()
                .is_some_and(|origin| !self.read_first.contains(origin))
                && !runner
                    .work
                    .engine
                    .pipeline
                    .robots_settled(&url, self.robots)
                    .await?
            {
                // A sitemap on another origin of the site (a `Sitemap:`
                // line, an index's child): the origin's own file is read
                // first, by the site's scout, and the sitemap waits for it
                // (crawl-03: it was asked before the file that disallows
                // it).
                let Ok(place) = Arc::clone(&runner.hub().in_flight).try_acquire_owned() else {
                    return Ok(true);
                };
                if let Some(origin) = origin {
                    self.read_first.insert(origin);
                }
                self.scouting.insert(site.clone());
                self.held.remove(&site);
                let pipeline = runner.work.engine.pipeline.clone();
                let stop = runner.stop.subscribe();
                let wish = self.robots;
                set.spawn(async move {
                    let _place = place;
                    let read = caught(pipeline.robots_read(&url, wish, need, stop)).await;
                    Back::RobotsFirst {
                        site,
                        url: file,
                        read: read.and_then(|read| read),
                    }
                });
                continue;
            }
            if self.robots_denies(runner, &url, &file).await? {
                continue;
            }
            // The site's scout: whoever asked for its robots.txt or a
            // sitemap before, else one chosen now. One marked address a
            // site, not two. A plain client that leaves from the host or
            // from a plain exit of the pool's own asks by itself.
            let plain = self.level == Level::Plain;
            let pipeline = &runner.work.engine.pipeline;
            let scout = if pipeline.needs_scout(&site, self.level).await? {
                let scout = pipeline
                    .scout_for(&url, &need.readers, need.readers_needed, self.level)
                    .await?;
                let Some(scout) = scout else {
                    // Nobody but the reader could ask, and a reader does
                    // not.
                    self.note_sitemap(&file, "no_scout", 0);
                    self.persist(runner).await?;
                    continue;
                };
                Some(scout)
            } else {
                None
            };
            if let Some(scout) = scout {
                // A scout the site turned away is not waited for through
                // its cooldown, and nobody asks in its place: the crawl
                // reads on without the file.
                let barred = pipeline.scout_barred(scout, &url).await?;
                if barred.is_some_and(|until| until > later(now, PATIENCE)) {
                    self.note_sitemap(&file, "no_scout", 0);
                    self.persist(runner).await?;
                    continue;
                }
            }
            let Ok(place) = Arc::clone(&runner.hub().in_flight).try_acquire_owned() else {
                return Ok(true);
            };
            let mut order = FetchOrder::get(url, Priority::Job);
            if plain {
                // The plain client, from the site's plain exit.
                order.level = Level::Plain;
            } else {
                // As a person who typed the address, in the scout's
                // browser.
                order.level = Level::Human;
                order.pin = scout;
                order.arrival = Some(Arrival::Typed);
            }
            // The file as the server sent it, beside what the browser
            // made of it.
            order.capture.raw = true;
            order.api_key = Some(runner.work.key.id);
            order.job = Some(runner.job.id);
            order.patience = Some(runner.work.patience());
            order.scout = true;
            // A scout asks once: a file that did not come is not asked for
            // again from another address.
            order.max_retries = Some(0);
            order.spec = json!({ "url": file.as_str(), "sitemap": true });
            self.scouting.insert(site.clone());
            self.held.remove(&site);
            let work = runner.work.clone();
            let signals = (runner.stop.subscribe(), None);
            let put_off = self.kept.put_off.get(&file).copied();
            set.spawn(async move {
                let _place = place;
                let begun = caught(work.sitemap_request(put_off))
                    .await
                    .unwrap_or_else(|_| Err(internal()));
                let (request, end) = match begun {
                    Ok((request, earlier)) => {
                        // Not said to be taken up: when another worker of the
                        // job asked with it meanwhile, the site was asked twice
                        // and is not to be asked a third time.
                        let end = work
                            .fetch((request, false), order, earlier, signals, &[])
                            .await;
                        (Some(request), end)
                    }
                    Err(end) => (None, end),
                };
                Back::Sitemap {
                    site,
                    url: file,
                    end: Box::new((request, end)),
                }
            });
        }
        Ok(false)
    }

    /// Writes down how reading a sitemap file went.
    fn note_sitemap(&mut self, file: &str, state: &str, urls: u64) {
        self.kept.put_off.remove(file);
        if let Some(one) = self
            .kept
            .progress
            .sitemaps
            .iter_mut()
            .find(|one| one.url == file)
        {
            state.clone_into(&mut one.state);
            one.urls = urls;
        }
    }

    /// Takes what a sitemap file names: pages become places to start
    /// from, further sitemaps of the same site wait to be read.
    fn take_sitemap(&mut self, runner: &Runner, site: &str, file: &str, report: &FetchReport) {
        let config = &runner.work.state.config().crawl;
        let last = report.last.as_ref();
        let status = last.and_then(|last| last.status);
        if matches!(status, Some(404 | 410)) {
            self.note_sitemap(file, "missing", 0);
            return;
        }
        let page = last.and_then(|last| last.page.as_deref());
        // A browser saves a file it cannot show (a gzipped sitemap) and says
        // the navigation was aborted: no failure of the site's. Measured:
        // Camoufox 152 hands the bytes over all the same, Chrome 155 hands
        // over nothing.
        let saved = page
            .and_then(|page| page.error.as_ref())
            .is_some_and(|error| error.code == NavigationErrorCode::Aborted);
        if !(report.outcome.is_success() || saved)
            || !status.is_some_and(|status| (200..300).contains(&status))
        {
            self.note_sitemap(file, "failed", 0);
            return;
        }
        let limits = sitemap::Limits {
            max_entries: usize::try_from(config.max_sitemap_urls).unwrap_or(usize::MAX),
            ..sitemap::Limits::default()
        };
        // The file as the site sent it: the body of the browser's page, or
        // the body the plain client of level 0 read (F99: that one was not
        // looked at, and every sitemap at level 0 was unreadable), read in
        // the encoding its `Content-Type` or its declaration names (F172).
        let content_type = last.and_then(|last| {
            last.headers
                .iter()
                .find(|header| header.name.eq_ignore_ascii_case("content-type"))
                .map(|header| header.value.clone())
        });
        let read = last.and_then(AttemptOutput::sent_body).and_then(|body| {
            // A panic is this file's failure, as in reading it (F456).
            let parse = || sitemap::parse_typed(&body, content_type.as_deref(), limits).ok();
            std::panic::catch_unwind(AssertUnwindSafe(parse)).unwrap_or_default()
        });
        let Some(read) = read else {
            // Nothing a sitemap can be read from: a gzipped file a Chrome
            // scout showed nothing of, or what is there is no sitemap.
            self.note_sitemap(file, "sitemap_unreadable", 0);
            return;
        };
        match read.kind {
            sitemap::Kind::Pages => {
                let mut taken = 0_u64;
                for entry in &read.entries {
                    if self
                        .frontier
                        .add_from_sitemap(&entry.url, entry.lastmod)
                        .is_some()
                    {
                        taken += 1;
                    }
                }
                self.note_sitemap(file, "read", taken);
            }
            sitemap::Kind::Index => {
                let most = usize::try_from(config.max_sitemaps).unwrap_or(usize::MAX);
                let taken =
                    SiteFiles::open(&mut self.kept.progress.sitemaps, site, &self.rules.seeds)
                        .add_index(read.entries.iter().map(|entry| &entry.url), most);
                self.note_sitemap(file, "index", taken);
            }
        }
    }

    /// Adds sitemaps of a site to those that wait to be read, when the
    /// crawl does not know them and the site has not as many as it may.
    /// Returns how many were added.
    fn add_sitemaps(&mut self, runner: &Runner, site: &str, urls: &[Url]) -> u64 {
        let most =
            usize::try_from(runner.work.state.config().crawl.max_sitemaps).unwrap_or(usize::MAX);
        SiteFiles::open(&mut self.kept.progress.sitemaps, site, &self.rules.seeds)
            .add_named(urls, most)
    }

    /// Takes the `robots.txt` of a seed's origin that came back: the
    /// sitemaps it names wait to be read, and where it names none (or
    /// there is no file) the guess `/sitemap.xml` does, as without it.
    async fn robots_back(
        &mut self,
        runner: &Runner,
        site: String,
        file: &str,
        read: Result<RobotsRead, SchedulerError>,
    ) -> Result<(), WorkError> {
        self.scouting.remove(&site);
        let Ok(origin) = Url::parse(file) else {
            self.note_sitemap(file, "failed", 0);
            return self.persist(runner).await;
        };
        let guess = origin.join("/sitemap.xml").ok();
        let (state, named, guessed) = match read {
            Ok(RobotsRead::Read { found, sitemaps }) => {
                // A sitemap of another site is that site's.
                let urls: Vec<Url> = sitemaps
                    .iter()
                    .filter_map(|sitemap| Url::parse(sitemap).ok())
                    .collect();
                let named = self.add_sitemaps(runner, &site, &urls);
                (if found { "read" } else { "missing" }, named, named == 0)
            }
            // The site's policy leaves the file alone by now.
            Ok(RobotsRead::NotAsked) => (NOT_READ, 0, true),
            Ok(RobotsRead::Unreachable { until }) => {
                if self.robots_mode(runner, &origin) == RobotsMode::Enforce {
                    // Nothing of the origin is asked for until the file
                    // can be had: the site waits, and the file with it.
                    self.held
                        .insert(site, (until, kage_scheduler::ROBOTS_UNAVAILABLE.to_owned()));
                    return self.persist(runner).await;
                }
                ("failed", 0, true)
            }
            // Nobody but a reader could ask, for the file or for a
            // sitemap, and a reader does not.
            Ok(RobotsRead::NoScout) => ("no_scout", 0, false),
            Ok(RobotsRead::Later(deferred)) => {
                let reason = deferred.reason.as_str();
                let until = deferred
                    .retry_at
                    .unwrap_or_else(|| later(runner.now(), default_wait(reason)));
                let long = until > later(runner.now(), PATIENCE);
                if long && self.robots_mode(runner, &origin) != RobotsMode::Enforce {
                    // Where the file is only reported nothing waits for
                    // it: the scout is away (the site turned it away, or
                    // it sleeps), and the crawl reads on without the file
                    // and without the sitemaps only it could ask for.
                    ("no_scout", 0, false)
                } else {
                    self.held.insert(site, (until, reason.to_owned()));
                    return self.persist(runner).await;
                }
            }
            // Nobody asked it to stop yet: it waits its turn again.
            Ok(RobotsRead::Stopped) => return Ok(()),
            Err(error) => {
                tracing::warn!(job = %runner.job.id, file, %error, "a robots.txt could not be read for a crawl");
                ("failed", 0, true)
            }
        };
        self.note_sitemap(file, state, named);
        if guessed && let Some(guess) = guess {
            self.add_sitemaps(runner, &site, &[guess]);
        }
        self.persist(runner).await
    }

    /// Takes the file of another origin that was read before a sitemap
    /// there (`file`). The sitemap waits as it did: it is weighed again
    /// with the file known, and one the file disallows is listed
    /// `robots_denied` and never asked for (crawl-03).
    async fn robots_first_back(
        &mut self,
        runner: &Runner,
        site: String,
        file: &str,
        read: Result<RobotsRead, SchedulerError>,
    ) -> Result<(), WorkError> {
        self.scouting.remove(&site);
        let origin = Url::parse(file)
            .ok()
            .and_then(|url| kage_scheduler::robots::origin_of(&url));
        match read {
            Ok(RobotsRead::Read { .. } | RobotsRead::NotAsked | RobotsRead::Stopped) => {}
            Ok(RobotsRead::Unreachable { until }) => {
                if Url::parse(file)
                    .is_ok_and(|url| self.robots_mode(runner, &url) == RobotsMode::Enforce)
                {
                    // Nothing of the origin is asked for until its file can
                    // be had: the site waits, and the sitemap with it; the
                    // file is read again then (the planner's review: a 503
                    // let the sitemap go at once, as nothing was known).
                    self.held
                        .insert(site, (until, kage_scheduler::ROBOTS_UNAVAILABLE.to_owned()));
                    if let Some(origin) = &origin {
                        self.read_first.remove(origin);
                    }
                }
            }
            // Nobody but a reader could ask, and a reader does not.
            Ok(RobotsRead::NoScout) => self.note_sitemap(file, "no_scout", 0),
            Ok(RobotsRead::Later(deferred)) => {
                // The site waits for its scout, and the file with it.
                let reason = deferred.reason.as_str();
                let until = deferred
                    .retry_at
                    .unwrap_or_else(|| later(runner.now(), default_wait(reason)));
                self.held.insert(site, (until, reason.to_owned()));
                if let Some(origin) = &origin {
                    // Read again when the site's turn comes.
                    self.read_first.remove(origin);
                }
            }
            Err(error) => {
                tracing::warn!(job = %runner.job.id, file, %error, "a robots.txt could not be read before a sitemap");
                self.note_sitemap(file, "failed", 0);
            }
        }
        self.persist(runner).await
    }

    /// Takes a sitemap that came back.
    async fn sitemap_back(
        &mut self,
        runner: &Runner,
        site: String,
        file: &str,
        (request, end): (Option<RequestId>, ItemEnd),
    ) -> Result<(), WorkError> {
        self.scouting.remove(&site);
        if let Some(request) = request {
            // Until it is noted how reading the file went.
            self.kept.put_off.insert(file.to_owned(), request);
        }
        match end {
            ItemEnd::Finished(report) => {
                // Whoever asked is a scout from here on, and no reader.
                let scouts = self.kept.scouts.entry(site.clone()).or_default();
                let asked = report
                    .attempts
                    .iter()
                    .filter_map(|attempt| attempt.persona_id)
                    .chain(report.persona.as_ref().map(|persona| persona.id));
                for persona in asked {
                    scouts.retain(|scout| *scout != persona);
                    scouts.push(persona);
                }
                self.take_sitemap(runner, &site, file, &report);
            }
            ItemEnd::Deferred { reason, until, .. } => {
                // It waits, and the site with it.
                let until = until.unwrap_or_else(|| later(runner.now(), default_wait(&reason)));
                self.held.insert(site, (until, reason));
            }
            // Nobody asked it to stop yet: it waits its turn again.
            ItemEnd::Stopped => {}
            ItemEnd::Stored { .. } | ItemEnd::Failed { .. } => {
                self.note_sitemap(file, "failed", 0);
            }
        }
        self.persist(runner).await
    }

    // --- pages -----------------------------------------------------------

    /// What an item of the crawl says about its page.
    fn view(
        &self,
        entry: EntryId,
        reached: Option<(ReachedField, Option<u32>)>,
        recorded: Option<&Recorded>,
        scroll: Option<ScrollView>,
    ) -> CrawlItemView {
        let page = self.frontier.entry(entry);
        CrawlItemView {
            depth: page.map_or(0, |page| page.depth),
            found_by: page.map_or("link", |page| page.source.as_str()).to_owned(),
            found_on: page
                .and_then(|page| page.found_on)
                .and_then(|on| self.shown(on)),
            reached: reached.map(|(reached, _)| reached),
            backs: reached.and_then(|(_, backs)| backs),
            // Where a redirect led: another page than the one asked for.
            // (The same page under another spelling is the item's own
            // address.)
            final_url: page
                .and_then(|page| page.final_url.as_ref().map(|landed| (page, landed)))
                .filter(|(page, landed)| {
                    kage_core::urlnorm::normalize(landed, &self.rules.normalize).as_str()
                        != page.key
                })
                .map(|(_, landed)| landed.to_string()),
            content_hash: page.and_then(|page| page.content_hash.clone()),
            duplicate_of: page
                .and_then(|page| page.duplicate_of)
                .and_then(|of| self.shown(of)),
            near_duplicate_of: page.and_then(|page| page.near_duplicate_of).and_then(
                |(of, bits)| {
                    Some(NearDuplicateView {
                        url: self.shown(of)?,
                        bits,
                    })
                },
            ),
            // The links of a page that repeats another are that page's:
            // nothing was taken from here.
            links: recorded
                .filter(|recorded| recorded.duplicate_of.is_none())
                .map(|recorded| LinksView {
                    found: recorded.links_found,
                    new: recorded.links_new,
                }),
            scroll,
            lastmod: page.and_then(|page| page.lastmod),
        }
    }

    /// Records a page a fetch came back with, and ends its item.
    async fn page_fetched(
        &mut self,
        runner: &Runner,
        mut item: JobItem,
        landed: Landed<'_>,
        report: &FetchReport,
    ) -> Result<(), WorkError> {
        let Landed {
            entry,
            flight,
            site,
        } = landed;
        let seq = position(entry);
        let back_limit = usize::try_from(self.rules.limits.back_limit).unwrap_or(usize::MAX);
        // Who reads the site in this place from now on: whoever got
        // through; one that was turned away is not waited for.
        let slot = self.slot(site, flight.slot);
        let before = slot.persona;
        for attempt in &report.attempts {
            if attempt.outcome.is_block()
                && attempt.persona_id.is_some()
                && slot.persona == attempt.persona_id
            {
                slot.persona = None;
            }
        }
        let read = report.outcome.is_success();
        if read && let Some(persona) = &report.persona {
            slot.persona = Some(persona.id);
        }
        if slot.persona != before {
            // Another persona has another tab.
            slot.tab.clear();
        }
        // A link the browser answered by saving a file: the site answered,
        // and the tab still shows the page the link stands on (F120).
        let file = read && report.reason.as_deref() == Some("download");
        let status = report.last.as_ref().and_then(|last| last.status);
        // An answer with no content (204, 205) leaves the tab where it was
        // too: it is a page reached, but none the tab shows (crawl-02).
        let stays = file || (read && matches!(status, Some(204 | 205)));
        let view = if read {
            let reached = reached_of(report);
            let landed = TabLanding {
                from: flight.from,
                came: came_of(report, flight.from.is_some(), file),
                stays,
            };
            tab_after(&mut slot.tab, seq, landed, back_limit);
            let asked = self
                .frontier
                .entry(entry)
                .map_or_else(|| report_url(report), |entry| Some(entry.url.clone()));
            // What the site answered with an error is no page of the
            // crawl: it was reached and is stored like any answer, and
            // nothing is taken from it (its links are the error page's).
            let answered = status.is_none_or(|status| (200..300).contains(&status));
            let recorded = asked.filter(|_| answered).map(|asked| {
                let page = page_of(report, &asked);
                self.frontier.record_read(entry, &page)
            });
            if recorded.is_none() {
                self.frontier.record_failed(entry);
            }
            // A file is no page reached: it is counted as none.
            if !file {
                self.kept.progress.reached.count(reached.0);
                metrics::counter!("kage_crawl_pages_total", "reached" => reached.0.as_str())
                    .increment(1);
            }
            let scroll = report
                .last
                .as_ref()
                .and_then(|last| last.page.as_deref())
                .and_then(scroll_of);
            self.view(entry, (!file).then_some(reached), recorded.as_ref(), scroll)
        } else {
            // The browser left a wall or the page did not come: whatever
            // the tab held is not relied on.
            slot.tab.clear();
            self.frontier.record_failed(entry);
            self.view(entry, None, None, None)
        };
        self.kept.flights.remove(&seq);
        self.read_at.insert(entry, crate::stored(runner.now()));
        // The page is recorded before its item is ended: a crawl that
        // changes hands between the two ends the item as the page ended.
        // What its result kept for such a hand-over is not needed after.
        self.persist(runner).await?;
        forget_reading(runner, &item).await;
        item.output = Some(view.stored());
        let state = if read {
            JobItemState::Succeeded
        } else {
            JobItemState::Failed
        };
        let error = error_of(report.outcome, report.reason.as_deref());
        runner
            .finish_item(item, state, Some(report.outcome), error)
            .await?;
        Ok(())
    }

    /// Records a page that ended without a fetch at hand, and ends its
    /// item: its result was stored before (with what the crawl took from
    /// it, `reading`, when the result kept that), or it could not be run
    /// at all.
    async fn page_ended(
        &mut self,
        runner: &Runner,
        mut item: JobItem,
        landed: Landed<'_>,
        (outcome, status): (Option<Outcome>, Option<u16>),
        error: Option<String>,
        reading: Option<&CrawlReading>,
    ) -> Result<(), WorkError> {
        let Landed {
            entry,
            flight,
            site,
        } = landed;
        let read = outcome.is_some_and(Outcome::is_success);
        // Nothing is taken from an error page, as in `page_fetched`.
        if read && status.is_none_or(|status| (200..300).contains(&status)) {
            // It was read: what it held is known from what was stored with
            // its result; without that, the crawl knows the page and none
            // of its links.
            if let Some(asked) = self.frontier.entry(entry).map(|entry| entry.url.clone()) {
                self.frontier
                    .record_read(entry, &page_read(reading, &asked));
            }
        } else {
            self.frontier.record_failed(entry);
        }
        self.slot(site, flight.slot).tab.clear();
        self.kept.flights.remove(&position(entry));
        self.read_at.insert(entry, crate::stored(runner.now()));
        self.persist(runner).await?;
        forget_reading(runner, &item).await;
        item.output = Some(self.view(entry, None, None, None).stored());
        let state = if read {
            JobItemState::Succeeded
        } else {
            JobItemState::Failed
        };
        runner.finish_item(item, state, outcome, error).await?;
        Ok(())
    }

    /// Puts an item off, to be sent again at a time or in its turn, and
    /// returns the attempts of its request. What a browser's attempt left in
    /// the tab is not known, and the place's next page may be read before the
    /// retry: the record of the tab is dropped (F53), and that is written
    /// down first, since who takes the crawl up relies on it.
    async fn put_off(
        &mut self,
        runner: &Runner,
        item: &JobItem,
        landed: Landed<'_>,
        wait: Option<(DateTime<Utc>, &str)>,
    ) -> Result<Vec<Attempt>, WorkError> {
        let attempts = runner.work.attempts_of(item.request_id).await?;
        if tried_in_a_browser(&attempts) {
            self.slot(landed.site, landed.flight.slot).tab.clear();
            self.persist(runner).await?;
        }
        runner.defer(item.id, wait).await?;
        Ok(attempts)
    }

    /// Takes a page that came back while the crawl goes on.
    async fn page_back(
        &mut self,
        runner: &Runner,
        entry: EntryId,
        flight: &Flight,
        ended: Ended,
    ) -> Result<(), WorkError> {
        let Ended {
            mut item,
            site,
            end,
            since,
        } = ended;
        self.busy.remove(&(site.clone(), flight.slot));
        self.told.remove(&item.id);
        let landed = Landed {
            entry,
            flight,
            site: &site,
        };
        let end = match end {
            ItemEnd::Failed { error, outcome } => {
                // Its request, when it has one, ends with it, as in a batch
                // (F109, F394).
                let read = runner.work.abandon(&item, &error, Next::Asks).await?;
                read.unwrap_or(ItemEnd::Failed { error, outcome })
            }
            end => end,
        };
        match end {
            ItemEnd::Finished(report) => {
                super::page_ended_on(&mut self.held, &site);
                // Only a page of the same place says something of the
                // visit a page there waits for: another place's visitor is
                // one it may not have anyway (review of #109).
                let page = PageEnd::of(&report, since);
                if let Some(queue) = self.again.get_mut(&site) {
                    let items = in_place(queue, &self.kept.flights, flight.slot);
                    page_lifts_alone(&mut self.alone, items, &page);
                }
                // A proxy that failed ends its persona's visits everywhere.
                let others = self.again.values_mut().flatten().map(|(item, _)| item);
                page_lifts_alone(&mut self.alone, others, &page.elsewhere());
                self.page_fetched(runner, item, landed, &report).await
            }
            ItemEnd::Stored {
                outcome,
                status,
                reason,
                reading,
            } => {
                let error = error_of(outcome, reason.as_deref());
                // What the crawl took from the page was stored with its
                // result: the page keeps its links (follow-up F49).
                let reading = reading.and_then(|stored| serde_json::from_value(stored).ok());
                let end = (Some(outcome), status);
                self.page_ended(runner, item, landed, end, error, reading.as_ref())
                    .await
            }
            ItemEnd::Failed { error, outcome } => {
                self.page_ended(runner, item, landed, (outcome, None), Some(error), None)
                    .await
            }
            ItemEnd::Deferred {
                reason,
                until,
                alone,
            } => {
                let until = until.unwrap_or_else(|| later(runner.now(), default_wait(&reason)));
                let wait = Some((until, reason.as_str()));
                let attempts = self.put_off(runner, &item, landed, wait).await?;
                item.state = JobItemState::Queued;
                item.not_before = Some(until);
                self.told.insert(item.id, reason.clone());
                // Its retry waits for the end of a visit the site's other
                // pages need not wait for (F240); with nobody known to have
                // tried it, it waits with its site.
                match alone
                    .then(|| AloneWait::of(reason.clone(), &attempts))
                    .flatten()
                {
                    Some(wait) => {
                        self.alone.insert(item.id, wait);
                    }
                    None => {
                        self.held.insert(site.clone(), (until, reason));
                    }
                }
                put_back(
                    self.again.entry(site).or_default(),
                    (item, entry),
                    |(item, _)| item.seq,
                );
                Ok(())
            }
            ItemEnd::Stopped => {
                // Nobody asked it to stop yet: it waits its turn again.
                self.put_off(runner, &item, landed, None).await?;
                item.state = JobItemState::Queued;
                put_back(
                    self.again.entry(site).or_default(),
                    (item, entry),
                    |(item, _)| item.seq,
                );
                Ok(())
            }
        }
    }

    /// Stops working the crawl: what is in the scheduler comes back, what
    /// waited is ended or left as the reason says, and the job is ended or
    /// given back.
    async fn end(
        &mut self,
        runner: &Runner,
        (mut ending, mut failed): (Ending, Option<WorkError>),
        mut set: JoinSet<Back>,
    ) -> Result<(), WorkError> {
        let _ = runner.stop.send(true);
        let (state, reason) = match ending {
            Ending::Cancelled => (JobItemState::Cancelled, "cancelled"),
            // What it waited for is each page's own (F268).
            Ending::Expired => (JobItemState::Failed, "expired: waiting"),
            Ending::Shutdown | Ending::Lost => (JobItemState::Queued, ""),
        };
        let over = matches!(ending, Ending::Cancelled | Ending::Expired);
        // A lease taken over while the crawl ends turns the end into a
        // lost one: what is left is waited for and nothing more is written
        // (F249).
        // What could not be written gives the job back once what is under
        // way is finished and kept, as in a batch (F391, F416).
        while let Some(joined) = set.join_next().await {
            let back = match joined {
                Ok(back) => back,
                Err(error) => {
                    failed = runner.first_of(failed, error.into());
                    continue;
                }
            };
            let written: Result<(), WorkError> = async {
                match (ending, back) {
                    // Not this runner's job any more: whoever has it finds
                    // everything as it stands.
                    (Ending::Lost, _) => {}
                    (_, Back::Sitemap { site, url, end }) => {
                        self.sitemap_back(runner, site, &url, *end).await?;
                    }
                    (_, Back::Robots { site, url, read }) => {
                        self.robots_back(runner, site, &url, read).await?;
                    }
                    (_, Back::RobotsFirst { site, url, read }) => {
                        self.robots_first_back(runner, site, &url, read).await?;
                    }
                    (
                        _,
                        Back::Page {
                            entry,
                            flight,
                            ended,
                        },
                    ) => {
                        let waits =
                            matches!(ended.end, ItemEnd::Deferred { .. } | ItemEnd::Stopped);
                        if !waits {
                            // A page that was under way is finished and kept.
                            self.page_back(runner, entry, &flight, *ended).await?;
                        } else if over {
                            // It was never asked for.
                            let said = if ending == Ending::Expired {
                                expired_in_flight(&ended.end, self.told.get(&ended.item.id))
                            } else {
                                reason.to_owned()
                            };
                            match self.close(runner, &ended.item, state, &said).await {
                                Err(error) if !error.is_lease_lost() => {
                                    failed = runner.first_of(failed.take(), error);
                                }
                                closed => {
                                    let ended = Ended {
                                        end: ItemEnd::Stopped,
                                        ..*ended
                                    };
                                    self.closed(runner, entry, &flight, (ended, closed?))
                                        .await?;
                                }
                            }
                        } else {
                            let wait = match &ended.end {
                                ItemEnd::Deferred { until, reason, .. } => {
                                    until.map(|until| (until, reason.as_str()))
                                }
                                _ => None,
                            };
                            let landed = Landed {
                                entry,
                                flight: &flight,
                                site: &ended.site,
                            };
                            self.put_off(runner, &ended.item, landed, wait).await?;
                        }
                    }
                }
                Ok(())
            }
            .await;
            match runner.kept(written) {
                Ok(Some(())) => {}
                Ok(None) => ending = Ending::Lost,
                Err(error) => failed = runner.first_of(failed, error),
            }
        }
        if let Some(error) = failed.filter(|_| ending != Ending::Lost) {
            // What a write that failed left out, when none came after it.
            let _ = self.persist(runner).await;
            return Err(error);
        }
        let done = self.ended(runner, ending, state, reason).await;
        runner.kept(done)?;
        Ok(())
    }

    /// What is written when the crawl has stopped and nothing of it is in
    /// the scheduler any more: the job ended, given back, or (lost)
    /// nothing.
    async fn ended(
        &mut self,
        runner: &Runner,
        ending: Ending,
        state: JobItemState,
        reason: &str,
    ) -> Result<(), WorkError> {
        match ending {
            Ending::Lost => {}
            Ending::Shutdown => {
                self.persist(runner).await?;
                runner.release(None).await?;
            }
            Ending::Cancelled | Ending::Expired => {
                // What waited to go into the scheduler again was never
                // asked for either.
                let left = std::mem::take(&mut self.again)
                    .into_iter()
                    .flat_map(|(site, queue)| {
                        queue
                            .into_iter()
                            .map(move |(item, entry)| (site.clone(), item, entry))
                    });
                // What could not be ended, and what is left after it, keeps
                // what it waited for until the job's next claim (F397).
                let mut failed: Option<WorkError> = None;
                for (site, item, entry) in left {
                    let said = if ending == Ending::Expired {
                        expired(told_to(&self.told, &item), self.held.get(&site))
                    } else {
                        reason.to_owned()
                    };
                    // One that cannot be kept is the database's: nor could
                    // the others be.
                    if failed.is_some() {
                        if runner.still_waits(item.id, &said).await {
                            continue;
                        }
                        break;
                    }
                    match self.close(runner, &item, state, &said).await {
                        Err(error) if !error.is_lease_lost() => failed = Some(error),
                        closed => {
                            let flight = self.flight_of(entry);
                            let ended = Ended {
                                item,
                                site,
                                end: ItemEnd::Stopped,
                                since: 0,
                            };
                            self.closed(runner, entry, &flight, (ended, closed?))
                                .await?;
                        }
                    }
                }
                if let Some(error) = failed {
                    return Err(error);
                }
                for one in &mut self.kept.progress.sitemaps {
                    if one.state == WAITING {
                        NOT_READ.clone_into(&mut one.state);
                    }
                }
                // A crawl that was stopped before it was through says
                // so, and is cancelled whatever its pages so far came to;
                // one that had nothing left ended as it would have. One that
                // expired before it was through says why as its error, and
                // did not succeed (F360).
                let unread = self.frontier.may_begin() && self.frontier.counts().waiting > 0;
                let cancelled = ending == Ending::Cancelled;
                self.kept.progress.ended = Some(
                    match (unread, cancelled) {
                        (true, true) => "cancelled",
                        (true, false) => "expired",
                        (false, _) if self.frontier.may_begin() => "completed",
                        (false, _) => "max_pages",
                    }
                    .to_owned(),
                );
                self.persist(runner).await?;
                let forced = (cancelled && unread).then_some(JobState::Cancelled);
                let error = (!cancelled && unread).then_some(reason);
                runner.finalize_as(forced, error).await?;
            }
        }
        Ok(())
    }

    /// Ends the request of a page that waited as the crawl ends, and its item
    /// with `said`. Returns what the page came to when it was read after all:
    /// its item is still open then (F393). An item that cannot be written now
    /// keeps what it waited for until the job's next claim (F397).
    async fn close(
        &self,
        runner: &Runner,
        item: &JobItem,
        state: JobItemState,
        said: &str,
    ) -> Result<Option<ItemEnd>, WorkError> {
        let closed = async {
            let read = runner.work.abandon(item, said, Next::Ends).await?;
            if read.is_none() {
                let said = Some(said.to_owned());
                runner.finish_item(item.clone(), state, None, said).await?;
            }
            Ok::<_, WorkError>(read)
        }
        .await;
        if matches!(&closed, Err(error) if !error.is_lease_lost()) {
            runner.still_waits(item.id, said).await;
        }
        closed
    }

    /// Records a page that [`Self::close`] closed: as one that was not read,
    /// or, read after all, with the links on it.
    async fn closed(
        &mut self,
        runner: &Runner,
        entry: EntryId,
        flight: &Flight,
        (ended, read): (Ended, Option<ItemEnd>),
    ) -> Result<(), WorkError> {
        if let Some(end) = read {
            let ended = Ended { end, ..ended };
            return self.page_back(runner, entry, flight, ended).await;
        }
        self.kept.flights.remove(&position(entry));
        self.frontier.put_back(entry);
        Ok(())
    }

    /// Ends a crawl that has nothing left to start.
    async fn complete(&mut self, runner: &Runner) -> Result<(), WorkError> {
        let through = self.frontier.may_begin() || self.frontier.counts().waiting == 0;
        self.kept.progress.ended = Some(if through { "completed" } else { "max_pages" }.to_owned());
        self.persist(runner).await?;
        runner.finalize(None).await?;
        Ok(())
    }
}

/// Holds an item that is taken up again to the headers its page may have: an
/// earlier release may have written it with all of the defaults (F306).
fn headers_home(item: &mut JobItem, seeds: &[Url]) {
    if let Value::Object(request) = &mut item.input
        && let Some(url) = request
            .get("url")
            .and_then(Value::as_str)
            .and_then(|url| Url::parse(url).ok())
    {
        keep_headers_home(request, &url, seeds);
    }
}

/// The address a report's request asked for, when it says.
/// Forgets what a crawl took from the page of an item's request, once
/// the crawl has recorded the page: it was kept for a hand-over between
/// the two. What cannot be forgotten now goes with the result's
/// retention.
async fn forget_reading(runner: &Runner, item: &JobItem) {
    let Some(request) = item.request_id else {
        return;
    };
    if let Err(error) = runner.store().results().forget_reading(request).await {
        tracing::warn!(%request, %error, "what a crawl took from a page could not be forgotten");
    }
}

fn report_url(report: &FetchReport) -> Option<Url> {
    report
        .last
        .as_ref()
        .and_then(|last| last.final_url.as_deref())
        .and_then(|url| Url::parse(url).ok())
}

impl Runner {
    /// Works a crawl: see the module documentation.
    pub(super) async fn crawl(&mut self) -> Result<(), WorkError> {
        let mut crawl = match Crawl::restore(self).await? {
            Ok(crawl) => crawl,
            Err(reason) => return self.fail_all(&reason).await,
        };
        crawl.seed(self).await?;
        crawl.resume(self).await?;
        let mut set: JoinSet<Back> = JoinSet::new();

        // A write refused because another claim took the lease (F249) is
        // noted by `kept`, and the top of the loop then ends the crawl as
        // lost: what is in the scheduler is waited for, nothing written.

        loop {
            if let Some(ending) = self.ending() {
                return crawl.end(self, (ending, None), set).await;
            }
            let now = self.now();
            // What a site waited for is over once its time has come.
            crawl.held.retain(|_, (until, _)| *until > now);
            // After what could not be read or written the job is given back,
            // as when the server stops: what is under way is finished first
            // (F416).
            let mut starved = match self.kept(crawl.start_sitemaps(self, &mut set, now).await) {
                Ok(Some(full)) => full,
                Ok(None) => continue,
                Err(error) => {
                    return crawl
                        .end(self, (Ending::Shutdown, self.first_of(None, error)), set)
                        .await;
                }
            };
            match self.kept(crawl.start_pages(self, &mut set, now).await) {
                Ok(Some(Some(full))) => starved |= full,
                // Another worker has the job.
                Ok(Some(None)) => return crawl.end(self, (Ending::Lost, None), set).await,
                Ok(None) => continue,
                Err(error) => {
                    return crawl
                        .end(self, (Ending::Shutdown, self.first_of(None, error)), set)
                        .await;
                }
            }

            // When to look again if nothing comes back first, and what
            // for: a held site's own reason, not that of a page of it that
            // waits by itself (review of #109).
            let next = crawl
                .held
                .values()
                .map(|(until, reason)| (*until, reason.as_str()))
                .chain(crawl.alone_until(now))
                .min_by_key(|(until, _)| *until)
                .map(|(until, reason)| (until, reason.to_owned()));
            if set.is_empty() && !starved {
                if !crawl.has_work() {
                    return crawl.complete(self).await;
                }
                if let Some((until, reason)) = next
                    .as_ref()
                    .filter(|(until, _)| *until > later(now, self.work.hold()))
                {
                    // Everything left waits: the job is given back, with
                    // what the first of it waits for.
                    crawl.persist(self).await?;
                    self.release(Some((*until, reason))).await?;
                    return Ok(());
                }
            }
            let wake = if starved {
                STARVED
            } else if let Some((until, _)) = next {
                (until - now).to_std().unwrap_or(Duration::ZERO)
            } else if set.is_empty() {
                // Something is left and nothing holds it: looked at again
                // at once, never slept on.
                Duration::from_secs(1)
            } else {
                Duration::from_hours(1)
            };
            let wake = self.or_deadline(wake);
            tokio::select! {
                Some(joined) = set.join_next(), if !set.is_empty() => {
                    let written = match joined {
                        Ok(Back::Page { entry, flight, ended }) => {
                            crawl.page_back(self, entry, &flight, *ended).await
                        }
                        Ok(Back::Sitemap { site, url, end }) => {
                            crawl.sitemap_back(self, site, &url, *end).await
                        }
                        Ok(Back::Robots { site, url, read }) => {
                            crawl.robots_back(self, site, &url, read).await
                        }
                        Ok(Back::RobotsFirst { site, url, read }) => {
                            crawl.robots_first_back(self, site, &url, read).await
                        }
                        Err(error) => Err(error.into()),
                    };
                    if let Err(error) = self.kept(written) {
                        return crawl.end(self, (Ending::Shutdown, self.first_of(None, error)), set).await;
                    }
                }
                _ = self.signal.changed() => {}
                () = tokio::time::sleep(wake) => {}
            }
        }
    }
}

/// The pages of a site's `again` that are read in place `slot`.
fn in_place<'a>(
    queue: &'a mut VecDeque<(JobItem, EntryId)>,
    flights: &'a BTreeMap<u64, Flight>,
    slot: usize,
) -> impl Iterator<Item = &'a mut JobItem> {
    queue
        .iter_mut()
        .filter(move |(_, entry)| {
            flights.get(&position(*entry)).map_or(0, |other| other.slot) == slot
        })
        .map(|(item, _)| item)
}

/// Where in a site's `again` the first page is that may be sent now: one
/// that does not wait by itself and that is `free` to go, as its caller
/// says: nobody reads in its place, and the key's day is not spent or it
/// was counted on it (F268). A page whose place is busy is passed over with
/// the others of its place, and the pages of the other places go (review of
/// #109).
fn next_to_send(
    queue: &VecDeque<(JobItem, EntryId)>,
    alone: &Alone,
    now: DateTime<Utc>,
    free: impl Fn(&JobItem, EntryId) -> bool,
) -> Option<usize> {
    queue
        .iter()
        .position(|(item, entry)| !waits_alone(alone, item, now) && free(item, *entry))
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use chrono::{TimeZone, Utc};
    use kage_browser::contract::{EXAMPLES_JSON, PageResult};
    use kage_core::domain::{FrontierEntry, FrontierSource, FrontierState};
    use kage_core::ids::{FrontierId, JobId, JobItemId};
    use kage_crawl::frontier::{Left, Source, State};
    use kage_crawl::scope::Skip;
    use serde_json::{Value, json};
    use url::Url;

    use super::{
        Came, MAX_URL_BYTES, NOT_READ, NOT_READ_LISTED, SiteFiles, SitemapView, TabLanding,
        WAITING, entry_at, entry_of, next_to_send, position, scroll_of, tab_after,
    };

    thread_local! {
        /// How many listed files this thread looked at ([`SiteFiles`]).
        pub(super) static LOOKED_AT: Cell<usize> = const { Cell::new(0) };
    }

    fn listed(site: &str, url: &str, state: &str) -> SitemapView {
        SitemapView {
            site: site.to_owned(),
            url: url.to_owned(),
            state: state.to_owned(),
            urls: 0,
        }
    }

    fn addresses(urls: &[&str]) -> Vec<Url> {
        urls.iter().map(|url| Url::parse(url).unwrap()).collect()
    }

    #[test]
    fn an_index_lists_each_file_of_its_site_once_and_the_first_are_read() {
        let seeds = addresses(&["https://example.org/"]);
        let mut sitemaps = vec![
            listed("example.org", "https://example.org/robots.txt", "read"),
            listed("other.example", "https://other.example/a.xml", WAITING),
            listed("example.org", "https://example.org/index.xml", WAITING),
        ];
        let urls = addresses(&[
            "https://example.org/a.xml",
            "https://example.org/index.xml",
            "https://other.example/b.xml",
            "https://example.org/a.xml",
            "https://maps.example.org/a.xml",
            "https://example.org/c.xml",
            "https://example.org/c.xml",
        ]);
        // The site's robots.txt is one of its files here.
        let taken = SiteFiles::open(&mut sitemaps, "example.org", &seeds).add_index(&urls, 4);
        assert_eq!(taken, 3);
        assert_eq!(
            sitemaps[3..],
            [
                listed("example.org", "https://example.org/a.xml", WAITING),
                listed("example.org", "https://maps.example.org/a.xml", WAITING),
                listed("example.org", "https://example.org/c.xml", NOT_READ),
            ]
        );
    }

    #[test]
    fn what_a_robots_txt_names_is_listed_until_the_site_has_enough() {
        let seeds = addresses(&["https://example.org/"]);
        let mut sitemaps = vec![listed(
            "example.org",
            "https://example.org/robots.txt",
            WAITING,
        )];
        let urls = addresses(&[
            "https://example.org/a.xml",
            "https://other.example/b.xml",
            "https://example.org/a.xml",
            "https://example.org/b.xml",
            "https://example.org/c.xml",
        ]);
        // Here the robots.txt itself does not count.
        let named = SiteFiles::open(&mut sitemaps, "example.org", &seeds).add_named(&urls, 2);
        assert_eq!(named, 2);
        assert_eq!(
            sitemaps[1..],
            [
                listed("example.org", "https://example.org/a.xml", WAITING),
                listed("example.org", "https://example.org/b.xml", WAITING),
            ]
        );
        let again = SiteFiles::open(&mut sitemaps, "example.org", &seeds).add_named(&urls, 2);
        assert_eq!((again, sitemaps.len()), (0, 3));
    }

    #[test]
    fn what_a_site_has_beyond_its_limit_is_listed_up_to_an_end() {
        let seeds = addresses(&["https://example.org/"]);
        let index = |name: &str| -> Vec<Url> {
            (0..NOT_READ_LISTED * 2)
                .map(|n| Url::parse(&format!("https://example.org/{name}/{n}.xml")).unwrap())
                .collect()
        };
        let mut sitemaps = Vec::new();
        LOOKED_AT.set(0);
        let taken =
            SiteFiles::open(&mut sitemaps, "example.org", &seeds).add_index(&index("a"), 10);
        let most = NOT_READ_LISTED + 10;
        assert_eq!(sitemaps.len(), most);
        assert_eq!(usize::try_from(taken).unwrap(), most);
        assert_eq!(LOOKED_AT.get(), most);
        assert_eq!(
            sitemaps.iter().filter(|one| one.state == WAITING).count(),
            10
        );

        // Whatever the files are called.
        let mut named = Vec::new();
        let robots: Vec<Url> = (0..NOT_READ_LISTED * 2)
            .map(|n| Url::parse(&format!("https://example.org/{n}/robots.txt")).unwrap())
            .collect();
        SiteFiles::open(&mut named, "example.org", &seeds).add_index(&robots, 10);
        assert_eq!(named.len(), most);

        // A further index of the site adds nothing, one of another site its
        // own files; each looks at what is listed once.
        LOOKED_AT.set(0);
        let more = SiteFiles::open(&mut sitemaps, "example.org", &seeds).add_index(&index("b"), 10);
        assert_eq!((more, sitemaps.len(), LOOKED_AT.get()), (0, most, most));
        LOOKED_AT.set(0);
        let other = addresses(&["https://other.example/a.xml"]);
        let more = SiteFiles::open(&mut sitemaps, "other.example", &seeds).add_index(&other, 10);
        assert_eq!((more, LOOKED_AT.get()), (1, most + 1));
    }

    #[test]
    fn every_file_a_site_names_counts_and_the_crawls_own_do_not() {
        let own = "https://example.org/robots.txt";
        let seeds = addresses(&["https://example.org/a", "https://shop.example.org/"]);
        let mut sitemaps = vec![
            listed("example.org", own, "read"),
            listed("example.org", "https://shop.example.org/robots.txt", "read"),
        ];
        let named = |sitemaps: &mut Vec<SitemapView>, urls: &[&str]| {
            SiteFiles::open(sitemaps, "example.org", &seeds).add_named(&addresses(urls), 3)
        };
        // Its own address and another site's list nothing.
        let first = [own, "https://other.example/robots.txt"];
        assert_eq!(named(&mut sitemaps, &first), 0);
        let of_a_host = [
            "https://maps.example.org/robots.txt",
            "https://example.org/a/robots.txt",
        ];
        assert_eq!(named(&mut sitemaps, &of_a_host), 2);
        let further = [
            "https://example.org/robots.txt?a",
            "https://news.example.org/robots.txt",
        ];
        assert_eq!(named(&mut sitemaps, &further), 1);
        assert_eq!(named(&mut sitemaps, &["https://example.org/b.xml"]), 0);
        assert_eq!(sitemaps.len(), 5);

        // A site has at most as many of the crawl's own.
        let seeds: Vec<Url> = (0..9)
            .map(|n| Url::parse(&format!("https://h{n}.example.org/")).unwrap())
            .collect();
        let robots: Vec<Url> = seeds
            .iter()
            .map(|seed| seed.join("/robots.txt").unwrap())
            .collect();
        let mut sitemaps = Vec::new();
        SiteFiles::open(&mut sitemaps, "example.org", &seeds).add_named(&robots, 3);
        assert_eq!(sitemaps.len(), 6);
    }

    #[test]
    fn a_file_no_request_can_be_made_for_is_not_listed() {
        let seeds = addresses(&["https://example.org/"]);
        let long = |bytes: usize| {
            let start = "https://example.org/";
            Url::parse(&format!("{start}{}", "a".repeat(bytes - start.len()))).unwrap()
        };
        let urls = [long(MAX_URL_BYTES + 1), long(MAX_URL_BYTES)];
        let mut sitemaps = Vec::new();
        let mut files = SiteFiles::open(&mut sitemaps, "example.org", &seeds);
        assert_eq!(files.add_index(&urls, 1), 1);
        assert_eq!((files.all, files.not_read), (1, 1));
        assert_eq!(files.add_named(&urls[..1], 5), 0);
        assert_eq!(sitemaps.len(), 1);
        assert_eq!(sitemaps[0].url.len(), MAX_URL_BYTES);
        assert_eq!(sitemaps[0].state, WAITING);

        // It is one of those that are not read.
        let mut urls = vec![long(MAX_URL_BYTES + 1); NOT_READ_LISTED - 1];
        urls.extend(addresses(&[
            "https://example.org/a",
            "https://example.org/b",
        ]));
        let mut files = SiteFiles::open(&mut sitemaps, "example.org", &seeds);
        assert_eq!(files.add_index(&urls, 1), 1);
        assert_eq!(
            sitemaps[1..],
            [listed("example.org", "https://example.org/a", NOT_READ)]
        );
    }

    /// Review of #109: the page to send again is the first that does not
    /// wait by itself and whose place is free; one whose place is busy
    /// holds back nothing of another place.
    #[test]
    fn a_page_to_send_again_waits_for_its_own_place_only() {
        use kage_core::domain::{JobItem, JobItemState};
        use std::collections::{HashMap, VecDeque};
        let noon = Utc.with_ymd_and_hms(2026, 10, 11, 12, 0, 0).unwrap();
        let item = |seq: u64, not_before| JobItem {
            id: JobItemId::new(),
            job_id: JobId::new(),
            seq,
            state: JobItemState::Queued,
            input: Value::Null,
            site: Some("a.example".to_owned()),
            request_id: None,
            outcome: None,
            output: None,
            error: None,
            not_before,
            claims: 0,
            created_at: noon,
            started_at: None,
            finished_at: None,
        };
        // Entries 0 and 1 are read in place 0, entries 2 and 3 in place 1.
        let place = |entry: usize| entry / 2;
        let later = Some(noon + chrono::Duration::minutes(10));
        let waiting = item(1, later);
        let mut alone = HashMap::new();
        alone.insert(
            waiting.id,
            super::super::AloneWait {
                reason: "no_persona".to_owned(),
                tried: Vec::new(),
                liftable: true,
            },
        );
        let queue: VecDeque<_> =
            VecDeque::from([(waiting, 2), (item(2, None), 0), (item(3, None), 3)]);

        let free = |busy: &[usize]| {
            let busy = busy.to_vec();
            move |_: &JobItem, entry: usize| !busy.contains(&place(entry))
        };
        // Both places free: the first that does not wait by itself.
        assert_eq!(next_to_send(&queue, &alone, noon, free(&[])), Some(1));
        // Place 0 busy: place 1's page goes; the one that waits stays.
        assert_eq!(next_to_send(&queue, &alone, noon, free(&[0])), Some(2));
        // Its time came: it goes first in place 1.
        assert_eq!(
            next_to_send(
                &queue,
                &alone,
                noon + chrono::Duration::minutes(11),
                free(&[0])
            ),
            Some(0)
        );
        assert_eq!(next_to_send(&queue, &alone, noon, free(&[0, 1])), None);
    }

    /// A reader's tab after a page: a click from a page further back cuts
    /// what came after it; a page shown is pushed; a file or no content is
    /// none; a typed answer with no content leaves the tab as it was (the
    /// review of #84); what is not certain is not kept (F53); the oldest go
    /// past the back limit.
    #[test]
    fn the_tab_holds_what_the_reader_sees() {
        let land = |from: Option<u64>, came: Came, stays: bool| TabLanding { from, came, stays };
        let link = |backs| Came::Link { backs: Some(backs) };
        let after = |tab: &[u64], seq: u64, landed: TabLanding| {
            let mut tab = tab.to_vec();
            tab_after(&mut tab, seq, landed, 3);
            tab
        };
        let nothing = [0_u64; 0];
        // Clicked on the open page, and after going back one.
        assert_eq!(after(&[0, 1], 2, land(Some(1), link(0), false)), [0, 1, 2]);
        assert_eq!(after(&[0, 1], 2, land(Some(0), link(1), false)), [0, 2]);
        // A clicked file or 204 after going back: the page it stands on. A
        // file's report does not say how far back that was: where it was not
        // the open page, what is behind it is not certain.
        let file = Came::Link { backs: None };
        assert_eq!(after(&[0, 1], 2, land(Some(1), file, true)), [0, 1]);
        assert_eq!(after(&[0, 1, 2], 3, land(Some(1), file, true)), [1]);
        assert_eq!(after(&[0, 1], 2, land(Some(9), file, true)), nothing);
        assert_eq!(after(&[0, 1], 2, land(Some(0), file, true)), [0]);
        assert_eq!(after(&[0, 1], 2, land(Some(0), link(1), true)), [0]);
        // An http client has no tab to lose count of.
        let referred = land(Some(1), Came::Referred, false);
        assert_eq!(after(&[0, 1, 2], 3, referred), [0, 1, 3]);
        // Typed: a page is pushed, nothing cut; a 204 or a file leaves the
        // tab, also one whose link stands on a page further back.
        for from in [None, Some(0)] {
            assert_eq!(after(&[0, 1], 2, land(from, Came::Typed, false)), [0, 1, 2]);
            assert_eq!(after(&[0, 1], 2, land(from, Came::Typed, true)), [0, 1]);
        }
        // Typed after going back over an entry for a link that was not there:
        // the entry is gone and no other, for a file or a 204 too.
        assert_eq!(
            after(&[0, 1, 2], 3, land(Some(1), link(1), false)),
            [0, 1, 3]
        );
        assert_eq!(after(&[0, 1, 2], 3, land(Some(1), link(1), true)), [0, 1]);
        // The page of the link stood nearer or further than the record has
        // it, or the record has it no more: the tab holds other entries.
        for (from, backs) in [(Some(0), 1), (Some(1), 0), (Some(1), 2), (Some(9), 0)] {
            assert_eq!(after(&[0, 1, 2], 3, land(from, link(backs), false)), [3]);
            assert_eq!(after(&[0, 1, 2], 3, land(from, link(backs), true)), nothing);
        }
        // Tried before in a browser, or the page of the link was not found:
        // only the page itself is known to be there.
        for from in [None, Some(1)] {
            assert_eq!(after(&[0, 1, 2], 3, land(from, Came::Unknown, false)), [3]);
            assert_eq!(
                after(&[0, 1, 2], 3, land(from, Came::Unknown, true)),
                nothing
            );
        }
        // At most three behind the open one.
        assert_eq!(
            after(&[0, 1, 2, 3], 4, land(Some(3), link(0), false)),
            [1, 2, 3, 4]
        );
    }

    fn row() -> FrontierEntry {
        let at = Utc.with_ymd_and_hms(2026, 10, 12, 9, 0, 0).unwrap();
        FrontierEntry {
            id: FrontierId::new(),
            job_id: JobId::new(),
            seq: 4,
            url: "https://example.org/a?utm_source=home".to_owned(),
            url_key: "https://example.org/a".to_owned(),
            site: "example.org".to_owned(),
            depth: 2,
            state: FrontierState::Done,
            skip_reason: None,
            source: FrontierSource::Link,
            found_on: Some(1),
            discovered_from: Some("https://example.org/".to_owned()),
            furniture: true,
            links: vec![5, 6],
            text_links: 1,
            spellings: vec![(6, "https://example.org/b?ref=a".to_owned())],
            final_url: Some("https://example.org/a/".to_owned()),
            left_site: false,
            content_hash: Some("ab".repeat(32)),
            simhash: Some(0xF000_0000_0000_000F),
            duplicate_of: Some(2),
            near_duplicate_of: Some((3, 5)),
            lastmod: Some(at),
            item_id: Some(JobItemId::new()),
            created_at: at,
            fetched_at: Some(at),
        }
    }

    fn page(change: impl FnOnce(&mut Value)) -> PageResult {
        let examples: Value = serde_json::from_str(EXAMPLES_JSON).unwrap();
        let mut page = examples["PageResult"][0].clone();
        change(&mut page);
        serde_json::from_value(page).unwrap()
    }

    #[test]
    fn a_stored_entry_is_the_frontiers_entry_and_a_broken_one_is_said_to_be() {
        type Break = fn(&mut FrontierEntry);
        let stored = row();
        let entry = entry_of(&stored).unwrap();
        assert_eq!(entry.key, stored.url_key);
        assert_eq!(entry.url.as_str(), stored.url);
        assert_eq!((entry.depth, entry.state), (2, State::Read));
        assert_eq!(entry.source, Source::Link);
        assert_eq!((entry.found_on, entry.furniture), (Some(1), true));
        assert_eq!(
            (entry.links.as_slice(), entry.text_links),
            ([5, 6].as_slice(), 1)
        );
        assert_eq!(entry.spellings[0].0, 6);
        assert_eq!(entry.spellings[0].1.as_str(), "https://example.org/b?ref=a");
        assert_eq!(
            entry.final_url.as_ref().map(url::Url::as_str),
            Some("https://example.org/a/")
        );
        assert_eq!(entry.duplicate_of, Some(2));
        assert_eq!(entry.near_duplicate_of, Some((3, 5)));
        assert_eq!(entry.lastmod, stored.lastmod);

        // Every state, and why a page is not read.
        for (state, reason, expected) in [
            (FrontierState::Queued, None, State::Waiting),
            (FrontierState::Fetching, None, State::Reading),
            (FrontierState::Failed, None, State::Failed),
            (
                FrontierState::Skipped,
                Some("hidden"),
                State::Skipped(Left::Scope(Skip::Hidden)),
            ),
            (
                FrontierState::Skipped,
                Some("already_read"),
                State::Skipped(Left::AlreadyRead),
            ),
            (
                FrontierState::Skipped,
                Some("ssrf_denied"),
                State::Skipped(Left::Guard),
            ),
        ] {
            let mut stored = row();
            stored.state = state;
            stored.skip_reason = reason.map(str::to_owned);
            assert_eq!(entry_of(&stored).unwrap().state, expected);
        }
        for (source, expected) in [
            (FrontierSource::Seed, Source::Seed),
            (FrontierSource::Sitemap, Source::Sitemap),
        ] {
            let mut stored = row();
            stored.source = source;
            assert_eq!(entry_of(&stored).unwrap().source, expected);
        }

        // What cannot be an entry is a corrupt row, never a guess.
        let broken: [(Break, &str); 5] = [
            (|row| row.url = "not an address".to_owned(), "url"),
            (
                |row| row.final_url = Some("nor this".to_owned()),
                "final_url",
            ),
            (
                |row| row.spellings = vec![(1, "nor this".to_owned())],
                "spellings",
            ),
            (
                |row| {
                    row.state = FrontierState::Skipped;
                    row.skip_reason = Some("because".to_owned());
                },
                "skip_reason",
            ),
            (
                |row| {
                    row.state = FrontierState::Skipped;
                    row.skip_reason = None;
                },
                "skip_reason",
            ),
        ];
        for (change, column) in broken {
            let mut stored = row();
            change(&mut stored);
            let error = entry_of(&stored).unwrap_err().to_string();
            assert!(error.contains(column), "{error}");
        }
        assert_eq!(entry_at(position(7)), 7);
    }

    #[test]
    fn the_end_of_a_pages_scrolling_is_shown_as_the_browser_said_it() {
        let read = |end: &str| {
            scroll_of(&page(|page| {
                page["behavior"]["scroll_ended_by"] = json!(end);
                page["behavior"]["scroll_reached"] = json!(0.25);
                page["behavior"]["patience_ms"] = json!(7000);
            }))
            .unwrap()
        };
        for end in ["depth", "patience", "page"] {
            let scroll = read(end);
            assert_eq!(scroll.ended_by.as_deref(), Some(end));
            assert_eq!(
                (scroll.reached, scroll.patience_ms),
                (Some(0.25), Some(7000))
            );
        }
        // Kage gives every page a patience: the time to reach it never
        // ends the scrolling, and is not shown as if it had.
        assert_eq!(read("budget").ended_by, None);
        assert_eq!(
            scroll_of(&page(|page| page["behavior"] = Value::Null)),
            None
        );
    }
}
