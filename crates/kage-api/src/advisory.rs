//! What a caller is told who asks a site for more than its visitors read
//! in a day (spec §16.7).
//!
//! Kage limits nobody's volume per persona: the caller decides and is told
//! (the owner's ruling of 2026-10-25). So this is a notice in the answer
//! that accepts a request, never a refusal, and a request is fetched the
//! same with and without it. What it rests on is known when the request is
//! accepted: the pages it names, the pacing and the visitors in force for
//! each site, and the pages the key has begun there today, which the
//! server counts in memory ([`crate::limits::SiteDays`]). Nothing is read
//! from the store for it.

use std::collections::BTreeMap;
use std::time::Duration;

use kage_core::config::{Config, EgressMode};
use kage_core::policy::{ActiveHoursMode, EffectivePolicy, PacingRequest, PolicySet};
use kage_core::schedule::reading::days_beyond_one;
use kage_core::urlnorm::normal_url;
use serde::{Deserialize, Serialize};
use url::Url;
use utoipa::ToSchema;

/// The most sites an advisory names; `sites_total` counts them all.
pub(crate) const MAX_SITES: usize = 20;

const A_DAY: Duration = Duration::from_hours(24);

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
    /// More `visitors`: the site allows more than the job asked for.
    Visitors,
    /// Another `pacing`, a custom profile among them, whose
    /// `daily_cap_per_persona_per_domain` is the caller's to set.
    Pacing,
}

/// The volume asked of one site, with the numbers an advisory rests on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct SiteVolume {
    /// The site: a host, as the pacing and the daily cap count it.
    #[schema(example = "example.org")]
    pub(crate) site: String,
    /// The pages this request asks of it: 1 for a fetch, the items of a
    /// batch, the `goto` steps of a flow, the `max_pages` of a crawl (the
    /// most it may ask of any one of its sites).
    #[schema(example = 900)]
    pub(crate) pages: u64,
    /// The pages this key had begun there before, since midnight UTC, as
    /// far as the server remembers: it counts them in memory, and forgets
    /// them when it restarts.
    #[schema(example = 0)]
    pub(crate) pages_today: u64,
    /// The visitors in force: how many personas read the site at a time.
    /// A job's `visitors`; 1 in a session and for a flow; for a fetch
    /// outside a session, the `domain_concurrency` of the pacing.
    #[schema(example = 1)]
    pub(crate) visitors: u32,
    /// The most pages one of them reads there in a day at the pacing in
    /// force: its daily cap, or fewer where its gaps and breaks leave no
    /// room for that many.
    #[schema(example = 300)]
    pub(crate) pages_per_visitor_per_day: u32,
    /// How many days those visitors need for `pages` and `pages_today`
    /// together; at least 2.
    #[schema(example = 3)]
    pub(crate) days: u64,
    /// What of the request would change that; empty when nothing would
    /// (the site's policy locks the pacing, and a visitor more is not to
    /// be had).
    pub(crate) changed_by: Vec<ChangedBy>,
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

/// What is known of one site while its pages are counted.
struct Site {
    policy: EffectivePolicy,
    pages: u64,
    /// The pages a day, the visitors that may read at a time, under the
    /// slowest pacing of the pages so far.
    pace: Option<(u32, u32)>,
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
    /// pacing the request names. Pages of one site with different pacings
    /// are counted under the slowest of them.
    pub(crate) fn ask(&mut self, url: &Url, pages: u64, pacing: Option<&PacingRequest>) {
        let Some(host) = site_of(url) else {
            return;
        };
        let site = self.sites.entry(host).or_insert_with_key(|host| Site {
            policy: self.policies.domains.resolve(host),
            pages: 0,
            pace: None,
        });
        site.pages = site.pages.saturating_add(pages);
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
        site.pace = Some(site.pace.map_or(pace, |slowest| slowest.min(pace)));
    }

    /// The advisory on these volumes, when one is called for. `today` says
    /// how many pages of a site the key had begun today.
    pub(crate) fn advisory(
        self,
        readers: Readers,
        today: impl Fn(&str) -> u64,
    ) -> Option<Advisory> {
        // Under `direct` a few personas stand for the host's one address,
        // and there are no others to read beside them.
        let personas = match self.config.egress.mode {
            EgressMode::Direct => self.config.egress.direct.personas,
            EgressMode::Proxies => u32::MAX,
        };
        let mut over: Vec<SiteVolume> = self
            .sites
            .into_iter()
            .filter_map(|(site, asked)| {
                let (pages_per_visitor_per_day, at_a_time) = asked.pace?;
                let most = at_a_time.min(personas).max(1);
                let visitors = match readers {
                    Readers::One => 1,
                    Readers::Asked(visitors) => visitors.clamp(1, most),
                    Readers::SitesOwn => most,
                };
                let pages_today = today(&site);
                let days = days_beyond_one(
                    asked.pages.saturating_add(pages_today),
                    visitors,
                    pages_per_visitor_per_day,
                )?;
                let mut changed_by = Vec::new();
                if matches!(readers, Readers::Asked(_)) && visitors < most {
                    changed_by.push(ChangedBy::Visitors);
                }
                if !asked.policy.pacing_locked {
                    changed_by.push(ChangedBy::Pacing);
                }
                Some(SiteVolume {
                    site,
                    pages: asked.pages,
                    pages_today,
                    visitors,
                    pages_per_visitor_per_day,
                    days,
                    changed_by,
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
            detail: format!(
                "{sites_total} site(s) are asked for more pages than the visitors in force read \
                 there in a day: up to {most} days of their reading. Nothing is refused for it. \
                 Once a visitor has read its day's pages another persona takes over, at another \
                 address; in a session, or while no other persona is free, the rest waits for the \
                 next day. A pacing that lets one address read more than a person does looks like \
                 a bot to the site"
            ),
            sites_total,
            sites: over,
        })
    }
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

    use kage_core::config::{Config, EgressMode};
    use kage_core::pacing::PacingProfiles;
    use kage_core::policy::{DomainPolicies, PacingRequest, PolicySet};
    use serde_json::json;
    use url::Url;

    use super::{Advisory, ChangedBy, MAX_SITES, Readers, Volumes, site_of};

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

    /// `pages` of one site under these policies, asked by `readers` after
    /// `before` pages today.
    fn told(
        policies: &PolicySet,
        config: &Config,
        pacing: Option<&PacingRequest>,
        (pages, before): (u64, u64),
        readers: Readers,
    ) -> Option<Advisory> {
        let mut volumes = Volumes::new(config, policies);
        volumes.ask(&url("https://Shop.example/a"), pages, pacing);
        volumes.advisory(readers, |site| {
            assert_eq!(site, "shop.example");
            before
        })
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
                "pages_today": 0,
                "visitors": 1,
                "pages_per_visitor_per_day": 300,
                "days": 2,
                "changed_by": ["visitors", "pacing"],
            }])
        );
        assert!(advisory.detail.contains("up to 2 days"), "{advisory:?}");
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
        // Under `direct` there are no more than stand for the host.
        let mut direct = config.clone();
        direct.egress.mode = EgressMode::Direct;
        let host = told(&policies, &direct, None, (301, 0), Readers::Asked(3)).unwrap();
        assert_eq!(host.sites[0].visitors, 1);
        assert_eq!(host.sites[0].changed_by, [ChangedBy::Pacing]);
    }

    #[test]
    fn a_fetch_counts_with_the_pages_of_the_day_before_it() {
        let (policies, config) = (policies("domains: {}\n"), config());
        let fetch = |before, readers| told(&policies, &config, None, (1, before), readers);

        // Outside a session a site's own number of visitors read it.
        assert_eq!(fetch(898, Readers::SitesOwn), None);
        assert_eq!(fetch(899, Readers::SitesOwn), None);
        let over = fetch(900, Readers::SitesOwn).unwrap().sites.remove(0);
        assert_eq!((over.pages, over.pages_today), (1, 900));
        assert_eq!((over.visitors, over.days), (3, 2));
        // A fetch has no `visitors` to raise.
        assert_eq!(over.changed_by, [ChangedBy::Pacing]);
        assert_eq!(fetch(299, Readers::One), None);
        assert!(fetch(300, Readers::One).is_some());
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
        // The slowest pacing of a site's pages counts.
        volumes.ask(&url("https://d.example/2"), 0, Some(&custom(1000, 100)));

        let advisory = volumes.advisory(Readers::Asked(1), |_| 0).unwrap();

        let named: Vec<(&str, u64, u64)> = advisory
            .sites
            .iter()
            .map(|site| (site.site.as_str(), site.pages, site.days))
            .collect();
        assert_eq!(
            named,
            [
                ("c.example", 800, 3),
                ("d.example", 300, 3),
                ("a.example", 301, 2),
                ("www.a.example", 301, 2),
            ]
        );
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
            .advisory(Readers::Asked(1), |site| before[site])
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
        assert_eq!(volumes.advisory(Readers::One, |_| 0), None);
    }
}
