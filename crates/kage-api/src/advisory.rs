//! What a caller is told who asks a site for more than its visitors read
//! in a day (spec §16.7).
//!
//! Kage limits nobody's volume per persona: the caller decides and is told
//! (the owner's ruling of 2026-10-25). So this is a notice in the answer
//! that accepts a request, never a refusal, and a request is fetched the
//! same with and without it. What it rests on is known when the request is
//! accepted: the pages it names, the pacing and the visitors in force for
//! each site, the key's pages there that were read today or still wait
//! ([`Before`]), and when the request can read no more: the end of its
//! session, the deadline of its job ([`Horizon`]).

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use chrono::{DateTime, Utc};
use kage_core::config::{Config, EgressMode};
use kage_core::ids::ApiKeyId;
use kage_core::persona::place::{instant_of, local_day, next_local_midnight};
use kage_core::policy::{ActiveHoursMode, EffectivePolicy, PacingRequest, PolicySet};
use kage_core::schedule::reading::{Paced, days_of_reading, unread_after};
use kage_core::urlnorm::normal_url;
use kage_persona::sessions::Pinned;
use serde::{Deserialize, Serialize};
use url::Url;
use utoipa::ToSchema;

use crate::state::ApiState;

/// The most sites an advisory names; `sites_total` counts them all.
pub(crate) const MAX_SITES: usize = 20;

const A_DAY: Duration = Duration::from_hours(24);

/// The most persona days a horizon counts: a session's or a job's days are
/// counted one by one up to it.
const MOST_DAYS: u64 = 400;

/// What an advisory is about. The names are stable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AdvisoryCode {
    /// The pages asked of a site are more than the visitors in force read
    /// there in a day at the pacing in force.
    VolumeOverADay,
}

/// What of the request would change an advisory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ChangedBy {
    /// More `visitors`: the site allows more than the job asked for. Never
    /// under `egress.mode: direct`, where every visitor has the host's one
    /// address.
    Visitors,
    /// Another `pacing`, a custom profile among them, whose
    /// `daily_cap_per_persona_per_domain` is the caller's to set.
    Pacing,
}

/// What ends a request before all its pages can be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum EndsBy {
    /// Its session: `sessions.max_lifetime` after it was opened at the
    /// latest. The items left fail `session_not_found`.
    Session,
    /// Its job's deadline (`jobs.max_age` after it was accepted). The items
    /// left fail `expired`.
    Deadline,
}

/// The end of a request that comes before its pages of a site can all be
/// read, whatever the order they are read in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct EndsFirst {
    /// What ends it.
    pub(crate) by: EndsBy,
    /// When, at the latest. A session ends sooner when it is not used for
    /// `sessions.idle_ttl`, which a job waiting for its persona's next day
    /// does not do.
    pub(crate) at: DateTime<Utc>,
    /// The fewest of the pages of the site, those of this request and those
    /// counted before it, that are not read by then.
    #[schema(example = 600)]
    pub(crate) unread: u64,
}

/// The volume asked of one site, with the numbers an advisory rests on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct SiteVolume {
    /// The site: a host, as the pacing and the daily cap count it.
    #[schema(example = "example.org")]
    pub(crate) site: String,
    /// The pages this request asks of it: 1 for a fetch, the items of a
    /// batch, 1 for a flow that goes to it (a flow is one request of each
    /// of its sites to the daily cap, however many pages it opens there),
    /// the `max_pages` of a crawl.
    #[schema(example = 900)]
    pub(crate) pages: u64,
    /// The requests of the same key there that counted against a daily cap
    /// today: since midnight UTC, or in a session since the local midnight
    /// of its persona, and only those its persona made. Counted in memory,
    /// as attempts are made; a server that starts again begins at nothing.
    #[schema(example = 0)]
    pub(crate) read_today: u64,
    /// The pages of the same key there that wait to be read: the items of
    /// its jobs that have not ended (a flow once, a crawl the pages it may
    /// still ask for) and its fetches under way; in a session, only those
    /// of the session.
    #[schema(example = 0)]
    pub(crate) waiting: u64,
    /// The visitors in force: how many personas read the site at a time.
    /// A job's `visitors`; 1 in a session and for a flow; for a fetch
    /// outside a session, the `domain_concurrency` of the pacing.
    #[schema(example = 1)]
    pub(crate) visitors: u32,
    /// The most pages one of them reads there in a day at the pacing that
    /// decides `days`: its daily cap, or fewer where its gaps and breaks
    /// leave no room for that many.
    #[schema(example = 300)]
    pub(crate) pages_per_visitor_per_day: u32,
    /// How many days of those visitors' reading `pages`, `read_today` and
    /// `waiting` are at their daily caps: at least 2. It is not how long
    /// they take: other keys' pages count against the same caps.
    #[schema(example = 3)]
    pub(crate) days: u64,
    /// What of the request would change that; empty when nothing would
    /// (the site's policy locks the pacing, and a visitor more is not to
    /// be had).
    pub(crate) changed_by: Vec<ChangedBy>,
    /// The end of the request that comes before these pages can be read,
    /// when that is certain: `null` otherwise.
    pub(crate) ends_first: Option<EndsFirst>,
}

/// Something the caller should know of a request that was accepted. It
/// changes nothing: the request is fetched as asked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct Advisory {
    /// What it is about, as a stable name.
    pub(crate) code: AdvisoryCode,
    /// The same in words.
    pub(crate) detail: String,
    /// How many sites of the request it is true of.
    #[schema(example = 1)]
    pub(crate) sites_total: u64,
    /// Those sites, the most days first; at most 20 of them.
    pub(crate) sites: Vec<SiteVolume>,
}

/// Who reads the sites of a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Readers {
    /// One persona, and the request cannot ask for more: a session's, or a
    /// flow's.
    One,
    /// As many as a job asked for.
    Asked(u32),
    /// As many as the site's pacing lets read at a time: a fetch outside a
    /// session.
    SitesOwn,
}

/// What a key has on a site before a request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Before {
    /// Its requests there that counted against a daily cap today.
    pub(crate) read_today: u64,
    /// Its pages there that wait to be read.
    pub(crate) waiting: u64,
}

/// A moment after which a request reads nothing, with the persona days
/// there are until then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Horizon {
    /// What it is.
    pub(crate) by: EndsBy,
    /// When.
    pub(crate) at: DateTime<Utc>,
    /// How many days of a persona's there are from now until then, today
    /// among them.
    pub(crate) days: u64,
}

impl Horizon {
    /// The last moment of a session, whose persona's days turn at its
    /// local midnight in `timezone`.
    pub(crate) fn session(now: DateTime<Utc>, last: DateTime<Utc>, timezone: &str) -> Self {
        let mut days = 1;
        let mut midnight = next_local_midnight(now, timezone);
        while midnight < last && days < MOST_DAYS {
            days += 1;
            midnight = next_local_midnight(midnight, timezone);
        }
        Self {
            by: EndsBy::Session,
            at: last,
            days,
        }
    }

    /// A job's deadline. Its personas may be anywhere: each has a day
    /// begun now, and one more for each midnight of its own until then,
    /// at most a day more than whole days fit.
    pub(crate) fn deadline(now: DateTime<Utc>, deadline: DateTime<Utc>) -> Self {
        let seconds = u64::try_from((deadline - now).num_seconds()).unwrap_or(0);
        Self {
            by: EndsBy::Deadline,
            at: deadline,
            days: seconds
                .div_ceil(A_DAY.as_secs())
                .saturating_add(1)
                .min(MOST_DAYS),
        }
    }
}

/// What is known of one site while its pages are counted.
struct Site {
    policy: EffectivePolicy,
    /// The pages of each pace: a day's pages of one visitor and how many
    /// visitors may read at a time.
    paces: BTreeMap<(u32, u32), u64>,
}

/// The volumes a request asks of its sites.
pub(crate) struct Volumes<'a> {
    config: &'a Config,
    policies: &'a PolicySet,
    sites: BTreeMap<String, Site>,
}

impl<'a> Volumes<'a> {
    /// Nothing asked yet, under the configuration and the policies in
    /// force.
    pub(crate) const fn new(config: &'a Config, policies: &'a PolicySet) -> Self {
        Self {
            config,
            policies,
            sites: BTreeMap::new(),
        }
    }

    /// Counts `pages` of the site of `url` that would be read with the
    /// pacing the request names.
    pub(crate) fn ask(&mut self, url: &Url, pages: u64, pacing: Option<&PacingRequest>) {
        let Some(host) = site_of(url) else {
            return;
        };
        let site = self.sites.entry(host).or_insert_with_key(|host| Site {
            policy: self.policies.domains.resolve(host),
            paces: BTreeMap::new(),
        });
        // A pacing that is none was refused before, or will be by whoever
        // fetches the page: an advisory refuses nothing.
        let Ok(decision) = site.policy.pacing_for(pacing, &self.policies.pacing) else {
            return;
        };
        let awake = if site.policy.active_hours == ActiveHoursMode::Ignore {
            A_DAY
        } else {
            let day = self.config.scheduler.active_hours.rules().usual_day();
            day.to_std().unwrap_or(A_DAY)
        };
        let pace = (
            decision.profile.pages_in_a_day(awake),
            decision.profile.domain_concurrency,
        );
        let asked = site.paces.entry(pace).or_default();
        *asked = asked.saturating_add(pages);
    }

    /// The sites asked of so far.
    pub(crate) fn sites(&self) -> impl Iterator<Item = &str> {
        self.sites.keys().map(String::as_str)
    }

    /// The advisory on these volumes, when one is called for. `before`
    /// says what the key has on a site already; `horizons` are when the
    /// request reads no more.
    pub(crate) fn advisory(
        self,
        readers: Readers,
        before: impl Fn(&str) -> Before,
        horizons: &[Horizon],
    ) -> Option<Advisory> {
        let direct = self.config.egress.mode == EgressMode::Direct;
        // Under `direct` a few personas stand for the host's one address,
        // and there are no others to read beside them.
        let personas = if direct {
            self.config.egress.direct.personas
        } else {
            u32::MAX
        };
        let mut horizons = horizons.to_vec();
        horizons.sort_by_key(|horizon| horizon.at);
        let mut over: Vec<SiteVolume> = self
            .sites
            .into_iter()
            .filter_map(|(site, asked)| {
                let at_a_time = asked.paces.keys().map(|pace| pace.1).max()?;
                let most = at_a_time.min(personas).max(1);
                let visitors = match readers {
                    Readers::One => 1,
                    Readers::Asked(visitors) => visitors.clamp(1, most),
                    Readers::SitesOwn => most,
                };
                let paced: Vec<Paced> = asked
                    .paces
                    .iter()
                    .map(|(&(a_day, _), &pages)| Paced { a_day, pages })
                    .collect();
                let had = before(&site);
                let counted = had.read_today.saturating_add(had.waiting);
                let (days, pages_per_visitor_per_day) = days_of_reading(&paced, counted, visitors)?;
                if days < 2 {
                    return None;
                }
                let mut changed_by = Vec::new();
                if matches!(readers, Readers::Asked(_)) && visitors < most && !direct {
                    changed_by.push(ChangedBy::Visitors);
                }
                if !asked.policy.pacing_locked {
                    changed_by.push(ChangedBy::Pacing);
                }
                let ends_first = horizons.iter().find_map(|horizon| {
                    let unread = unread_after(&paced, counted, visitors, horizon.days);
                    (unread > 0).then_some(EndsFirst {
                        by: horizon.by,
                        at: horizon.at,
                        unread,
                    })
                });
                Some(SiteVolume {
                    site,
                    pages: paced.iter().map(|one| one.pages).sum(),
                    read_today: had.read_today,
                    waiting: had.waiting,
                    visitors,
                    pages_per_visitor_per_day,
                    days,
                    changed_by,
                    ends_first,
                })
            })
            .collect();
        let most = over.iter().map(|site| site.days).max()?;
        let sites_total = u64::try_from(over.len()).unwrap_or(u64::MAX);
        // Stable: sites of as many days stay in the order of their names.
        over.sort_by_key(|site| std::cmp::Reverse(site.days));
        over.truncate(MAX_SITES);
        Some(Advisory {
            code: AdvisoryCode::VolumeOverADay,
            detail: detail(sites_total, most, direct),
            sites_total,
            sites: over,
        })
    }
}

/// The advisory in words: what happens to pages past a day, as the
/// scheduler does it.
fn detail(sites: u64, days: u64, direct: bool) -> String {
    let others = if direct {
        "Under egress.mode direct every persona has the host's one address: more visitors \
         are more pages from it."
    } else {
        "The site's other personas read on meanwhile, each from an address of its own, as \
         many at a time as the visitors in force."
    };
    format!(
        "{sites} site(s) are asked for more pages than the visitors in force read there in a \
         day at their daily caps: up to {days} days of it. Nothing is refused for it. A \
         persona whose day's pages of a site are read reads no more there until its own \
         midnight. {others} In a session its one persona waits for its next day, and the \
         session ends after sessions.idle_ttl without use, or sessions.max_lifetime after it \
         was opened: its items left then fail session_not_found. A job's items not read by its \
         deadline fail expired. ends_first says when either is certain."
    )
}

/// Whose pages of a site a request is counted with.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Counting<'a> {
    /// The key's, whichever persona reads them: its requests since midnight
    /// UTC, and all its pages that wait.
    Key,
    /// A session's: the requests its persona made for the key since the
    /// persona's own midnight, and the pages that wait in the session.
    Session(&'a Pinned),
}

/// What `key` has on each of `sites`, as an advisory counts it: from the
/// tally in memory, and the pages of its open jobs in the store. A store
/// that cannot be read counts nothing waiting, with a warning: an advisory
/// fails no request.
pub(crate) async fn before_on(
    state: &ApiState,
    key: ApiKeyId,
    sites: &[String],
    counting: Counting<'_>,
) -> BTreeMap<String, Before> {
    let now = state.clock().now();
    let (since, persona, session) = match counting {
        Counting::Key => (midnight_utc(now), None, None),
        Counting::Session(pinned) => {
            let zone = &pinned.persona.timezone;
            let midnight = local_day(now, zone)
                .and_hms_opt(0, 0, 0)
                .map_or(now, |midnight| instant_of(midnight, zone));
            (
                midnight,
                Some(pinned.persona.id),
                Some(pinned.session.id.as_str()),
            )
        }
    };
    let mut before: BTreeMap<String, Before> = sites
        .iter()
        .map(|site| {
            let counted = state.limits().tally().of(key, site, persona, since);
            let had = Before {
                read_today: counted.read,
                waiting: counted.under_way,
            };
            (site.clone(), had)
        })
        .collect();
    if sites.is_empty() {
        return before;
    }
    let jobs = state.store().jobs();
    let waiting = match jobs.waiting_on_sites(key, sites, session).await {
        Ok(waiting) => waiting,
        Err(error) => {
            tracing::warn!(%error, "the pages that wait could not be read for an advisory");
            Vec::new()
        }
    };
    for (site, pages) in waiting {
        if let Some(had) = before.get_mut(&site) {
            had.waiting = had.waiting.saturating_add(pages);
        }
    }
    let most_pages = state.config().jobs.max_items;
    let crawls = match jobs.open_crawls_of_key(key, session, most_pages).await {
        Ok(crawls) => crawls,
        Err(error) => {
            tracing::warn!(%error, "the crawls that wait could not be read for an advisory");
            Vec::new()
        }
    };
    for crawl in crawls {
        // Its `max_pages` once for each host of its seeds, as it was told.
        let hosts: BTreeSet<String> = crawl
            .seeds
            .iter()
            .filter_map(|seed| Url::parse(seed).ok())
            .filter_map(|seed| site_of(&seed))
            .collect();
        for host in hosts {
            if let Some(had) = before.get_mut(&host) {
                had.waiting = had.waiting.saturating_add(crawl.left);
            }
        }
    }
    before
}

/// The midnight UTC that began the day of `now`.
fn midnight_utc(now: DateTime<Utc>) -> DateTime<Utc> {
    now.date_naive()
        .and_hms_opt(0, 0, 0)
        .map_or(now, |midnight| midnight.and_utc())
}

/// The site of an address as the pacing and the daily cap know it: its
/// host, in the one normal form the pipeline gives it (F104).
pub(crate) fn site_of(url: &Url) -> Option<String> {
    let normal = normal_url(url).ok();
    let host = normal.as_ref().unwrap_or(url).host_str()?;
    Some(host.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use chrono::{DateTime, Duration, TimeZone, Utc};
    use kage_core::config::{Config, EgressMode};
    use kage_core::pacing::PacingProfiles;
    use kage_core::policy::{DomainPolicies, PacingRequest, PolicySet};
    use serde_json::json;
    use url::Url;

    use super::{
        Advisory, Before, ChangedBy, EndsBy, Horizon, MAX_SITES, Readers, Volumes, site_of,
    };

    const PACING: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../policies/pacing-profiles.yaml"
    ));
    const SIGNATURES: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../policies/block-signatures.yaml"
    ));

    fn policies(domains: &str) -> PolicySet {
        PolicySet {
            domains: DomainPolicies::from_yaml(domains).unwrap(),
            pacing: PacingProfiles::from_yaml(PACING).unwrap(),
            signatures: kage_core::classifier::SignatureSet::from_yaml(SIGNATURES).unwrap(),
            consent: kage_core::policy::ConsentDialogs::default(),
        }
    }

    fn config() -> Config {
        let set = [
            ("KAGE__DATABASE__URL", "postgres://kage@localhost/kage"),
            ("KAGE__SIDECAR__TOKEN", "token"),
            (
                "KAGE__SECRETS__MASTER_KEY",
                "0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f",
            ),
        ];
        let set = set.map(|(key, value)| (key.to_owned(), value.to_owned()));
        Config::load(None, set).unwrap()
    }

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    fn custom(gap_ms: u64, cap: u32) -> PacingRequest {
        let profile = serde_json::from_value(json!({
            "gap_ms": { "dist": "uniform", "min": gap_ms, "max": gap_ms },
            "burst_pages": { "min": 10, "max": 10 },
            "burst_break_ms": { "dist": "uniform", "min": 0, "max": 0 },
            "daily_cap_per_persona_per_domain": cap,
            "domain_concurrency": 2,
            "domain_rpm": 60,
        }));
        PacingRequest::Custom(profile.unwrap())
    }

    fn profile(name: &str) -> PacingRequest {
        PacingRequest::Profile(name.to_owned())
    }

    fn noon() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 20, 12, 0, 0).unwrap()
    }

    /// `pages` of one site under these policies, asked by `readers` after
    /// `before` pages read today.
    fn told(
        policies: &PolicySet,
        config: &Config,
        pacing: Option<&PacingRequest>,
        (pages, before): (u64, u64),
        readers: Readers,
    ) -> Option<Advisory> {
        let mut volumes = Volumes::new(config, policies);
        volumes.ask(&url("https://Shop.example/a"), pages, pacing);
        volumes.advisory(
            readers,
            |site| {
                assert_eq!(site, "shop.example");
                Before {
                    read_today: before,
                    waiting: 0,
                }
            },
            &[],
        )
    }

    #[test]
    fn a_days_pages_say_nothing_and_one_more_says_what_it_rests_on() {
        let (policies, config) = (policies("domains: {}\n"), config());
        let one = |pages| told(&policies, &config, None, (pages, 0), Readers::Asked(1));

        assert_eq!(one(299), None);
        assert_eq!(one(300), None);
        let advisory = one(301).unwrap();

        let value = serde_json::to_value(&advisory).unwrap();
        assert_eq!(value["code"], "volume_over_a_day");
        assert_eq!(value["sites_total"], 1);
        assert_eq!(
            value["sites"],
            json!([{
                "site": "shop.example",
                "pages": 301,
                "read_today": 0,
                "waiting": 0,
                "visitors": 1,
                "pages_per_visitor_per_day": 300,
                "days": 2,
                "changed_by": ["visitors", "pacing"],
                "ends_first": null,
            }])
        );
        assert!(advisory.detail.contains("up to 2 days"), "{advisory:?}");
        assert!(advisory.detail.contains("an address of its own"));
        // It is read back as it was written: a job keeps it.
        assert_eq!(serde_json::from_value::<Advisory>(value).unwrap(), advisory);
    }

    #[test]
    fn the_visitors_in_force_share_the_pages_and_are_offered_while_there_are_more() {
        let (policies, config) = (policies("domains: {}\n"), config());
        let site = |pages, readers| {
            told(&policies, &config, None, (pages, 0), readers).map(|told| told.sites[0].clone())
        };

        assert_eq!(site(600, Readers::Asked(2)), None);
        let two = site(601, Readers::Asked(2)).unwrap();
        assert_eq!((two.visitors, two.days), (2, 2));
        assert_eq!(two.changed_by, [ChangedBy::Visitors, ChangedBy::Pacing]);
        // Three are the most `human` lets read at a time.
        let three = site(901, Readers::Asked(3)).unwrap();
        assert_eq!((three.visitors, three.days), (3, 2));
        assert_eq!(three.changed_by, [ChangedBy::Pacing]);
        // A session's persona, or a flow's, is one and stays one.
        let pinned = site(301, Readers::One).unwrap();
        assert_eq!(pinned.visitors, 1);
        assert_eq!(pinned.changed_by, [ChangedBy::Pacing]);
    }

    #[test]
    fn under_direct_more_visitors_are_never_offered_and_it_says_they_share_one_address() {
        let policies = policies("domains: {}\n");
        let mut direct = config();
        direct.egress.mode = EgressMode::Direct;
        direct.egress.direct.personas = 3;

        let one = told(&policies, &direct, None, (301, 0), Readers::Asked(1)).unwrap();
        assert_eq!(one.sites[0].visitors, 1);
        assert_eq!(one.sites[0].changed_by, [ChangedBy::Pacing]);
        assert!(one.detail.contains("the host's one address"), "{one:?}");
        assert!(!one.detail.contains("an address of its own"), "{one:?}");
        // No more than stand for the host read at a time.
        direct.egress.direct.personas = 1;
        let host = told(&policies, &direct, None, (301, 0), Readers::Asked(3)).unwrap();
        assert_eq!(host.sites[0].visitors, 1);
    }

    #[test]
    fn a_fetch_counts_with_the_pages_of_the_day_before_it() {
        let (policies, config) = (policies("domains: {}\n"), config());
        let fetch = |before, readers| told(&policies, &config, None, (1, before), readers);

        // Outside a session a site's own number of visitors read it.
        assert_eq!(fetch(898, Readers::SitesOwn), None);
        assert_eq!(fetch(899, Readers::SitesOwn), None);
        let over = fetch(900, Readers::SitesOwn).unwrap().sites.remove(0);
        assert_eq!((over.pages, over.read_today), (1, 900));
        assert_eq!((over.visitors, over.days), (3, 2));
        // A fetch has no `visitors` to raise.
        assert_eq!(over.changed_by, [ChangedBy::Pacing]);
        assert_eq!(fetch(299, Readers::One), None);
        assert!(fetch(300, Readers::One).is_some());
        // What waits counts as what was read.
        let mut volumes = Volumes::new(&config, &policies);
        volumes.ask(&url("https://shop.example/a"), 1, None);
        let waiting = |site: &str| Before {
            read_today: 100,
            waiting: if site == "shop.example" { 200 } else { 0 },
        };
        let over = volumes.advisory(Readers::One, waiting, &[]).unwrap();
        assert_eq!(
            (over.sites[0].read_today, over.sites[0].waiting),
            (100, 200)
        );
    }

    #[test]
    fn the_pacing_in_force_decides_the_requests_own_unless_the_policy_locks_it() {
        let config = config();
        let open = policies("domains: {}\n");
        let custom_cap = custom(1000, 5);
        let site = |policies: &PolicySet, pacing: &PacingRequest, pages| {
            told(policies, &config, Some(pacing), (pages, 0), Readers::One)
                .map(|told| told.sites[0].clone())
        };

        assert_eq!(site(&open, &custom_cap, 5), None);
        let six = site(&open, &custom_cap, 6).unwrap();
        assert_eq!((six.pages_per_visitor_per_day, six.days), (5, 2));
        // A custom pacing may as well ask for more a day than `human` does.
        assert_eq!(site(&open, &custom(1000, 1000), 1000), None);
        // Ten minutes a page leave room for 96 in the 16 hours a persona is
        // awake, and for 144 where its nights are ignored.
        let slow = custom(600_000, 1000);
        assert_eq!(site(&open, &slow, 96), None);
        assert_eq!(
            site(&open, &slow, 97).unwrap().pages_per_visitor_per_day,
            96
        );
        let sleepless = policies("defaults: { active_hours: ignore }\ndomains: {}\n");
        assert_eq!(site(&sleepless, &slow, 144), None);
        assert_eq!(
            site(&sleepless, &slow, 145)
                .unwrap()
                .pages_per_visitor_per_day,
            144
        );

        // A locked policy keeps its own pacing, which no request changes.
        let locked = policies("defaults: { pacing: patient, pacing_locked: true }\ndomains: {}\n");
        assert_eq!(site(&locked, &custom_cap, 150), None);
        let over = site(&locked, &custom_cap, 151).unwrap();
        assert_eq!(over.pages_per_visitor_per_day, 150);
        assert_eq!(over.changed_by, []);

        // A profile that does not exist refuses nothing here.
        let unknown = PacingRequest::Profile("nobody".to_owned());
        assert_eq!(site(&open, &unknown, 100_000), None);
    }

    #[test]
    fn pages_of_several_pacings_are_over_a_day_only_when_no_order_fits_one() {
        let (policies, config) = (policies("domains: {}\n"), config());
        let mixed = |fast: u64, patient: u64| {
            let mut volumes = Volumes::new(&config, &policies);
            let page = url("https://shop.example/a");
            volumes.ask(&page, fast, Some(&profile("fast")));
            volumes.ask(&page, patient, Some(&profile("patient")));
            volumes.advisory(Readers::Asked(1), |_| Before::default(), &[])
        };

        // The patient page first, then the fast ones: one day of one
        // persona (the review of #123, point 5).
        assert_eq!(mixed(4999, 1), None);
        let fast = mixed(5000, 1).unwrap().sites.remove(0);
        assert_eq!(
            (fast.pages, fast.days, fast.pages_per_visitor_per_day),
            (5001, 2, 5000)
        );
        let patient = mixed(10, 151).unwrap().sites.remove(0);
        assert_eq!((patient.days, patient.pages_per_visitor_per_day), (2, 150));
    }

    #[test]
    fn a_session_or_a_deadline_that_ends_first_is_named_with_what_it_leaves() {
        let (policies, config) = (policies("domains: {}\n"), config());
        let now = noon();
        // A session that ends at 18:00 UTC, its persona in Berlin, whose
        // next day begins at 23:00 UTC: one day of the persona's.
        let session = Horizon::session(now, now + Duration::hours(6), "Europe/Berlin");
        assert_eq!((session.by, session.days), (EndsBy::Session, 1));
        // In Tokyo the persona's next day begins at 15:00 UTC.
        let tokyo = Horizon::session(now, now + Duration::hours(6), "Asia/Tokyo");
        assert_eq!(tokyo.days, 2);
        let deadline = Horizon::deadline(now, now + Duration::days(7));
        assert_eq!((deadline.by, deadline.days), (EndsBy::Deadline, 8));
        assert_eq!(Horizon::deadline(now, now - Duration::days(1)).days, 1);

        let read = |pages, readers, horizons: &[Horizon]| {
            let mut volumes = Volumes::new(&config, &policies);
            volumes.ask(&url("https://shop.example/a"), pages, None);
            volumes
                .advisory(readers, |_| Before::default(), horizons)
                .map(|told| told.sites[0].clone())
        };

        // 301 pages in a session of one persona day leave one unread.
        let ends = read(301, Readers::One, &[session, deadline]).unwrap();
        let first = ends.ends_first.unwrap();
        assert_eq!(
            (first.by, first.at, first.unread),
            (EndsBy::Session, session.at, 1)
        );
        // Two of its days read 600.
        assert_eq!(read(600, Readers::One, &[tokyo]).unwrap().ends_first, None);
        assert_eq!(
            read(601, Readers::One, &[tokyo])
                .unwrap()
                .ends_first
                .unwrap()
                .unread,
            1
        );
        // Eight days of one visitor are 2400 pages under `human`: 3000 are
        // not read by the deadline (the review's 34 days were 10 000).
        let late = read(3000, Readers::Asked(1), &[deadline]).unwrap();
        assert_eq!(late.days, 10);
        let first = late.ends_first.unwrap();
        assert_eq!((first.by, first.unread), (EndsBy::Deadline, 600));
        assert_eq!(
            read(2400, Readers::Asked(1), &[deadline])
                .unwrap()
                .ends_first,
            None
        );
        // Nothing is said of a request that is within its end.
        assert_eq!(read(300, Readers::One, &[session]), None);
    }

    #[test]
    fn every_site_is_weighed_alone_and_the_longest_are_named_first() {
        let (policies, config) = (
            policies("domains: { b.example: { pacing: fast } }\n"),
            config(),
        );
        let mut volumes = Volumes::new(&config, &policies);
        // Two hosts are two sites, each with a cap of its own; a trailing
        // dot is the same host.
        for (page, pages) in [
            ("https://a.example/", 301),
            ("https://b.example/", 4000),
            ("https://c.example/", 400),
            ("https://c.example./", 400),
            ("https://d.example/", 300),
            ("https://www.a.example/", 301),
        ] {
            volumes.ask(&url(page), pages, None);
        }
        // 101 pages of d.example under a cap of 100 are over a day, and
        // so are the 401 together under the cap of 300.
        volumes.ask(&url("https://d.example/2"), 101, Some(&custom(1000, 100)));
        assert_eq!(volumes.sites().count(), 5);

        let advisory = volumes
            .advisory(Readers::Asked(1), |_| Before::default(), &[])
            .unwrap();

        let named: Vec<(&str, u64, u64)> = advisory
            .sites
            .iter()
            .map(|site| (site.site.as_str(), site.pages, site.days))
            .collect();
        assert_eq!(
            named,
            [
                ("c.example", 800, 3),
                ("a.example", 301, 2),
                ("d.example", 401, 2),
                ("www.a.example", 301, 2),
            ]
        );
        assert_eq!(advisory.sites[2].pages_per_visitor_per_day, 100);
        assert_eq!(advisory.sites_total, 4);
    }

    #[test]
    fn at_most_twenty_sites_are_named_and_all_are_counted() {
        let (policies, config) = (policies("domains: {}\n"), config());
        let mut volumes = Volumes::new(&config, &policies);
        let mut before = BTreeMap::new();
        for number in 0..30_u64 {
            volumes.ask(&url(&format!("https://s{number:02}.example/")), 301, None);
            before.insert(format!("s{number:02}.example"), number * 300);
        }

        let advisory = volumes
            .advisory(
                Readers::Asked(1),
                |site| Before {
                    read_today: before[site],
                    waiting: 0,
                },
                &[],
            )
            .unwrap();

        assert_eq!(advisory.sites_total, 30);
        assert_eq!(advisory.sites.len(), MAX_SITES);
        assert_eq!(advisory.sites[0].site, "s29.example");
        assert_eq!(advisory.sites[0].days, 31);
        assert_eq!(advisory.sites[MAX_SITES - 1].site, "s10.example");
    }

    #[test]
    fn a_site_is_the_host_in_its_one_form() {
        assert_eq!(
            site_of(&url("http://Shop.Example.:8080/a")).as_deref(),
            Some("shop.example")
        );
        assert_eq!(site_of(&url("data:text/plain,a")), None);
        let (policies, config) = (policies("domains: {}\n"), config());
        let mut volumes = Volumes::new(&config, &policies);
        volumes.ask(&url("data:text/plain,a"), 1000, None);
        assert_eq!(
            volumes.advisory(Readers::One, |_| Before::default(), &[]),
            None
        );
    }
}
