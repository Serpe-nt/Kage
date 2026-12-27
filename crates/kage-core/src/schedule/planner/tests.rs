//! The planner under a clock that is only a number: its rules one by one,
//! then whole days of twenty personas (the simulations of the M7
//! acceptance: pacing as the profiles say, bursts, breaks and visits, daily
//! caps in each persona's own zone, the breaker opening and closing, and
//! no two personas in lockstep).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration as StdDuration;

use jiff::{SignedDuration, Timestamp, civil};
use uuid::Uuid;

use super::{
    Coming, Completion, Decision, Dispatch, DomainFacts, Held, Leg, PROXY_SUSPICION, PersonaView,
    PlainDispatch, Planner, PlannerRules, Refusal, RetryPause, Visitors, Work,
};
use crate::domain::{BreakerState, CountryCode, DomainBreaker, Engine, PersonaDomainState, Render};
use crate::ids::PersonaId;
use crate::outcome::Outcome;
use crate::pacing::{Distribution, IntRange, Lognormal, PacingProfile, PacingProfiles, Uniform};
use crate::persona::{pacing_factor, place};
use crate::policy::{ActiveHoursMode, Cooldowns};
use crate::schedule::breaker::BreakerRules;
use crate::schedule::day::{self, DayBook, DayRules};
use crate::schedule::politeness::{Courtesy, ServerErrorRules};
use crate::schedule::queue::{Priority, Ticket};
use crate::schedule::retry::{AttemptVerdict, CooldownRules, cooldown_for, cooldown_seed};
use crate::schedule::selection::Network;
use crate::seed::Seed;

const SHIPPED: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../policies/pacing-profiles.yaml"
));

/// Parsed once: a reading of YAML runs on a thread of its own with a deep
/// stack, and the simulations ask for the profile at every page.
fn human() -> PacingProfile {
    static HUMAN: std::sync::LazyLock<PacingProfile> = std::sync::LazyLock::new(|| {
        *PacingProfiles::from_yaml(SHIPPED)
            .unwrap()
            .require("human")
            .unwrap()
    });
    *HUMAN
}

/// `human` without visits, a rest, caps and limits: one persona's bare
/// cadence of gaps and breaks.
fn bare() -> PacingProfile {
    PacingProfile {
        visit_bursts: None,
        visit_break_ms: None,
        rest_ms: None,
        daily_cap_per_persona_per_domain: 1_000_000,
        domain_concurrency: 1000,
        domain_rpm: 100_000,
        ..human()
    }
}

/// Pages a few seconds apart with no breaks, for tests about other things.
fn brisk() -> PacingProfile {
    PacingProfile {
        gap_ms: Distribution::Uniform(Uniform {
            min: 2000.0,
            max: 4000.0,
        }),
        burst_pages: IntRange { min: 50, max: 50 },
        burst_break_ms: Distribution::Uniform(Uniform { min: 0.0, max: 0.0 }),
        ..bare()
    }
}

fn day_rules() -> DayRules {
    let time = |hour, minute| civil::time(hour, minute, 0, 0);
    DayRules::new(
        (time(6, 30), time(8, 30)),
        (time(22, 30), time(0, 30)),
        StdDuration::from_mins(20),
    )
}

fn rules() -> PlannerRules {
    PlannerRules {
        max_browser_sessions: 6,
        max_http_inflight: 20,
        max_per_engine: 3,
        visitor_wait: StdDuration::from_secs(5),
        visit_idle: StdDuration::from_mins(10),
        visit_start_spacing: Lognormal {
            median: 700.0,
            p95: 2500.0,
            min: Some(150.0),
            max: None,
        },
        day: day_rules(),
        server_errors: ServerErrorRules {
            after: 3,
            pause: StdDuration::from_secs(30),
            max_pause: StdDuration::from_mins(10),
        },
        breaker_max_pause: StdDuration::from_hours(6),
        breaker_trial_timeout: StdDuration::from_mins(10),
    }
}

/// Noon in Berlin on a summer day: everyone there is awake.
fn noon() -> Timestamp {
    "2026-07-14T10:00:00Z".parse::<Timestamp>().unwrap()
}

fn in_millis(span: SignedDuration) -> i64 {
    i64::try_from(span.as_millis()).unwrap()
}

fn secs(count: i64) -> SignedDuration {
    SignedDuration::from_secs(count)
}

fn millis(count: i64) -> SignedDuration {
    SignedDuration::from_millis(count)
}

fn id(number: u128) -> PersonaId {
    PersonaId::from_uuid(Uuid::from_u128(number + 1))
}

/// Persona `number`: chromium for even numbers and firefox for odd ones,
/// in Berlin, each in a /24 and an autonomous system of its own.
fn persona(number: u8) -> PersonaView {
    PersonaView {
        id: id(u128::from(number)),
        seed: Seed::from_u64(u64::from(number)),
        engine: if number.is_multiple_of(2) {
            Engine::Chromium
        } else {
            Engine::Firefox
        },
        country: "DE".parse().ok(),
        timezone: "Europe/Berlin".to_owned(),
        ready: true,
        ready_at: None,
        http: true,
        level_one: true,
        network: Network::of(
            Some(IpAddr::V4(Ipv4Addr::new(198, 51, number, 10))),
            Some(&format!("AS{}", 64_500 + u32::from(number))),
        ),
    }
}

fn personas(count: u8) -> Vec<PersonaView> {
    (0..count).map(persona).collect()
}

fn work(domain: &str) -> Work {
    Work {
        domain: domain.to_owned(),
        priority: Priority::Job,
        render: Render::Browser,
        pin: None,
        exclude: Vec::new(),
        avoid: Vec::new(),
        engines: Engine::ALL.to_vec(),
        countries: None,
        prefer_countries: Vec::new(),
        visitors: None,
        pacing: brisk(),
        active_hours: ActiveHoursMode::Ignore,
        breaker_threshold: 5,
        breaker_pause: StdDuration::from_mins(30),
        retry_pause: None,
        not_before: None,
        give_up_at: None,
        wall_ends: None,
        plain: false,
        scout: false,
        legs: Vec::new(),
    }
}

fn sync(domain: &str) -> Work {
    Work {
        priority: Priority::Sync,
        ..work(domain)
    }
}

type Refused = (Timestamp, Ticket, Refusal, Option<Timestamp>);

/// How an attempt ends, given when.
type Ending = Box<dyn FnMut(&Dispatch, Timestamp) -> Outcome>;

/// A world for the planner: a clock that is a number, the stored facts as
/// a map, and attempts that take as long and end as the test says.
struct Sim {
    planner: Planner,
    now: Timestamp,
    facts: HashMap<String, DomainFacts>,
    views: HashMap<PersonaId, PersonaView>,
    flying: Vec<(Timestamp, Dispatch)>,
    /// Every attempt that left, with the moment it did.
    log: Vec<(Timestamp, Dispatch)>,
    refused: Vec<Refused>,
    /// Every attempt that ended, with the moment and how.
    ended: Vec<(Timestamp, Dispatch, Outcome)>,
    takes: Box<dyn FnMut(&Dispatch) -> SignedDuration>,
    ends: Ending,
    breaker: BreakerRules,
}

impl Sim {
    fn new(personas: Vec<PersonaView>) -> Self {
        let mut planner = Planner::new(rules(), Seed::from_u64(99));
        planner.set_personas(personas.clone());
        Self {
            planner,
            now: noon(),
            facts: HashMap::new(),
            views: personas.into_iter().map(|view| (view.id, view)).collect(),
            flying: Vec::new(),
            log: Vec::new(),
            refused: Vec::new(),
            ended: Vec::new(),
            takes: Box::new(|_| millis(300)),
            ends: Box::new(|_, _| Outcome::Ok),
            breaker: BreakerRules {
                threshold: 5,
                pause: StdDuration::from_mins(30),
                max_pause: StdDuration::from_hours(6),
                trial_timeout: StdDuration::from_mins(10),
            },
        }
    }

    fn submit(&mut self, work: Work) -> Ticket {
        self.facts.entry(work.domain.clone()).or_default();
        self.planner.submit(work, self.now)
    }

    fn state(&mut self, persona: PersonaId, domain: &str) -> &mut PersonaDomainState {
        self.facts
            .entry(domain.to_owned())
            .or_default()
            .states
            .entry(persona)
            .or_insert_with(|| PersonaDomainState::new(persona, domain))
    }

    fn land(&mut self, dispatch: &Dispatch) {
        let now = self.now;
        let outcome = (self.ends)(dispatch, now);
        let seed = self.views[&dispatch.persona].seed;
        let cooldown = cooldown_for(
            &Cooldowns::default(),
            &AttemptVerdict::plain(outcome),
            &CooldownRules {
                floor: StdDuration::from_mins(5),
                jitter: 0.1,
            },
            &cooldown_seed(&seed, &dispatch.domain, now),
        )
        .and_then(|cooldown| SignedDuration::try_from(cooldown).ok());
        self.state(dispatch.persona, &dispatch.domain)
            .record_outcome(outcome, now, cooldown);
        let rules = self.breaker;
        let facts = self.facts.entry(dispatch.domain.clone()).or_default();
        if outcome.is_block() {
            facts
                .breaker
                .get_or_insert_with(|| DomainBreaker::closed(dispatch.domain.clone(), now))
                .record_block(now, &rules);
        } else if outcome.is_success()
            && let Some(breaker) = &mut facts.breaker
        {
            breaker.record_success(now);
        }
        let courtesy = match outcome {
            Outcome::ProviderError | Outcome::Timeout => Courtesy::ServerError,
            _ => Courtesy::Answered,
        };
        assert!(self.planner.complete(
            dispatch.grant,
            now,
            Completion {
                courtesy,
                blocked: outcome.is_block(),
                proxy_failed: false,
            },
        ));
        self.ended.push((now, dispatch.clone(), outcome));
    }

    /// Everything that happens at the current moment: attempts that are
    /// over come back, and the planner plans until it has nothing to say.
    fn settle(&mut self) {
        loop {
            let now = self.now;
            let (due, flying): (Vec<_>, Vec<_>) = std::mem::take(&mut self.flying)
                .into_iter()
                .partition(|(ends, _)| *ends <= now);
            self.flying = flying;
            let landed = !due.is_empty();
            for (_, dispatch) in due {
                self.land(&dispatch);
            }
            let decisions = self.planner.plan(now, &self.facts);
            if decisions.is_empty() && !landed {
                return;
            }
            for decision in decisions {
                match decision {
                    Decision::Dispatch(dispatch) => {
                        let zone = self.views[&dispatch.persona].timezone.clone();
                        let today = place::local_day(now, &zone);
                        self.state(dispatch.persona, &dispatch.domain)
                            .record_request(now, today);
                        if dispatch.trial
                            && let Some(breaker) = self
                                .facts
                                .get_mut(&dispatch.domain)
                                .and_then(|facts| facts.breaker.as_mut())
                        {
                            breaker.begin_trial(now);
                        }
                        let ends = now + (self.takes)(&dispatch);
                        self.flying.push((ends, dispatch.clone()));
                        self.log.push((now, dispatch));
                    }
                    Decision::Refuse {
                        work,
                        reason,
                        retry_at,
                    } => self.refused.push((now, work, reason, retry_at)),
                    // The simulations make persona work only.
                    Decision::Plain(plain) => panic!("{plain:?}"),
                }
            }
        }
    }

    /// The next moment anything can happen by itself.
    fn next_event(&self) -> Option<Timestamp> {
        let landing = self.flying.iter().map(|(ends, _)| *ends).min();
        match (self.planner.wake_at(), landing) {
            (Some(wake), Some(landing)) => Some(wake.min(landing)),
            (wake, landing) => wake.or(landing),
        }
    }

    /// Runs until `end`: everything before `end` happens, nothing at it.
    /// `feed` is called at the start and then every `tick`, to add work.
    fn run(&mut self, end: Timestamp, tick: SignedDuration, mut feed: impl FnMut(&mut Self)) {
        let mut next_tick = self.now;
        loop {
            if self.now >= next_tick {
                feed(self);
                next_tick += tick;
            }
            self.settle();
            let next = self
                .next_event()
                .map_or(next_tick, |event| event.min(next_tick));
            if next >= end {
                self.now = end;
                return;
            }
            // The planner never asks to be woken in the past.
            assert!(next > self.now, "{next} at {}", self.now);
            self.now = next;
        }
    }

    /// Runs until `end` with no new work.
    fn run_until(&mut self, end: Timestamp) {
        self.run(end, SignedDuration::from_hours(24), |_| {});
    }

    /// Runs until `end`, calling `feed` whenever anything happened and at
    /// least every `tick`: for work that is topped up as it leaves.
    fn run_fed(&mut self, end: Timestamp, tick: SignedDuration, mut feed: impl FnMut(&mut Self)) {
        let mut next_tick = self.now;
        loop {
            if self.now >= next_tick {
                next_tick += tick;
            }
            feed(self);
            self.settle();
            feed(self);
            self.settle();
            let next = self
                .next_event()
                .map_or(next_tick, |event| event.min(next_tick));
            if next >= end {
                self.now = end;
                return;
            }
            assert!(next > self.now, "{next} at {}", self.now);
            self.now = next;
        }
    }

    fn starts_of(&self, persona: PersonaId) -> Vec<&(Timestamp, Dispatch)> {
        self.log
            .iter()
            .filter(|(_, dispatch)| dispatch.persona == persona)
            .collect()
    }
}

fn dispatched(decisions: &[Decision]) -> Vec<&Dispatch> {
    decisions
        .iter()
        .filter_map(|decision| match decision {
            Decision::Dispatch(dispatch) => Some(dispatch),
            Decision::Refuse { .. } | Decision::Plain(_) => None,
        })
        .collect()
}

fn facts_for(domains: &[&str]) -> HashMap<String, DomainFacts> {
    domains
        .iter()
        .map(|domain| ((*domain).to_owned(), DomainFacts::default()))
        .collect()
}

fn percentile(sorted: &[i64], p: f64) -> i64 {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    let index = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[index]
}

// --- The rules, one by one ---------------------------------------------

#[test]
fn a_request_leaves_at_once_on_a_persona_that_is_free() {
    let mut planner = Planner::new(rules(), Seed::from_u64(1));
    planner.set_personas(personas(1));
    assert_eq!(planner.seed(), &Seed::from_u64(1));
    assert_eq!(planner.rules(), &rules());
    let ticket = planner.submit(work("example.org"), noon() - secs(2));
    assert_eq!(planner.depth(Priority::Job), 1);
    assert_eq!(planner.depth(Priority::Sync), 0);
    assert_eq!(planner.domains_waiting(), ["example.org"]);

    // What is stored about the domain is not known yet: nothing leaves.
    assert_eq!(planner.plan(noon(), &HashMap::new()), []);
    assert_eq!(planner.depth(Priority::Job), 1);

    let decisions = planner.plan(noon(), &facts_for(&["example.org"]));

    let [Decision::Dispatch(dispatch)] = decisions.as_slice() else {
        panic!("{decisions:?}");
    };
    assert_eq!(dispatch.work, ticket);
    assert_eq!(dispatch.persona, id(0));
    assert_eq!(dispatch.domain, "example.org");
    assert_eq!(dispatch.render, Render::Browser);
    assert_eq!(dispatch.waited, secs(2));
    assert!(dispatch.starts_visit);
    assert_eq!(dispatch.page_of_visit, 1);
    assert!(!dispatch.ends_visit && !dispatch.ends_burst);
    assert!(!dispatch.trial && !dispatch.woken);
    // The next page of the persona: a gap of the profile, at its pace.
    let wait = dispatch.next_slot - noon();
    assert!(wait >= secs(2) && wait < secs(4), "{wait}");
    assert_eq!(planner.depth(Priority::Job), 0);
    assert_eq!(planner.domains_waiting(), Vec::<String>::new());
    assert_eq!(planner.in_flight(Render::Browser), 1);
    assert_eq!(planner.in_flight(Render::Http), 0);
    assert_eq!(planner.visitors("example.org", noon()), 1);
    assert_eq!(planner.visitors("example.net", noon()), 0);
    // Nothing waits: nothing to wake up for.
    assert_eq!(planner.wake_at(), None);
    assert_eq!(planner.plan(noon(), &facts_for(&["example.org"])), []);

    assert!(planner.complete(
        dispatch.grant,
        noon() + secs(1),
        Completion {
            courtesy: Courtesy::Answered,
            blocked: false,
            proxy_failed: false,
        }
    ));
    assert_eq!(planner.in_flight(Render::Browser), 0);
    // A grant is reported once.
    assert!(!planner.complete(
        dispatch.grant,
        noon() + secs(1),
        Completion {
            courtesy: Courtesy::Answered,
            blocked: false,
            proxy_failed: false,
        }
    ));
}

#[test]
fn sync_work_leaves_before_jobs_that_arrived_earlier() {
    let mut sim = Sim::new(personas(1));
    sim.takes = Box::new(|_| secs(1));
    let job = sim.submit(work("example.org"));
    let urgent = sim.submit(sync("example.org"));

    sim.run_until(noon() + secs(30));

    let order: Vec<Ticket> = sim.log.iter().map(|(_, dispatch)| dispatch.work).collect();
    assert_eq!(order, [urgent, job]);
    // The second page is the same persona's, a gap after the first began.
    let (first, second) = (&sim.log[0], &sim.log[1]);
    assert_eq!(second.0, first.1.next_slot);
    assert!(!second.1.starts_visit);
    assert_eq!(second.1.page_of_visit, 2);
    assert_eq!(second.1.waited, second.0 - noon());
}

#[test]
fn a_stop_refuses_everything_until_it_is_lifted() {
    let mut planner = Planner::new(rules(), Seed::from_u64(1));
    planner.set_personas(personas(2));
    assert_eq!(planner.stop(), None);
    let facts = facts_for(&["example.org"]);
    for stop in [Refusal::EgressUnsafe, Refusal::BandwidthExhausted] {
        planner.set_stop(Some(stop));
        assert_eq!(planner.stop(), Some(stop));
        let ticket = planner.submit(sync("example.org"), noon());

        assert_eq!(
            planner.plan(noon(), &facts),
            [Decision::Refuse {
                work: ticket,
                reason: stop,
                retry_at: None
            }]
        );
        assert_eq!(planner.depth(Priority::Sync), 0);
        assert_eq!(planner.reserve(id(0), true), Err(Held::Stopped(stop)));
    }
    // An operator's own self-test is let through the stop.
    let grant = planner.reserve(id(0), false).unwrap();
    planner.complete(
        grant,
        noon(),
        Completion {
            courtesy: Courtesy::NotTheSite,
            blocked: false,
            proxy_failed: false,
        },
    );

    planner.set_stop(None);
    planner.submit(sync("example.org"), noon());
    assert_eq!(dispatched(&planner.plan(noon(), &facts)).len(), 1);
}

#[test]
fn only_a_persona_that_fits_the_request_serves_it() {
    let mut not_ready = persona(0);
    not_ready.ready = false;
    let mut browser_only = persona(1);
    browser_only.http = false;
    browser_only.level_one = false;
    let mut french = persona(2);
    french.country = "FR".parse().ok();
    let mut nowhere = persona(4);
    nowhere.country = None;
    nowhere.http = false;
    let facts = facts_for(&["example.org"]);
    let served_by = |change: fn(&mut Work)| {
        let mut planner = Planner::new(rules(), Seed::from_u64(1));
        planner.set_personas([
            not_ready.clone(),
            browser_only.clone(),
            french.clone(),
            nowhere.clone(),
        ]);
        let mut work = work("example.org");
        change(&mut work);
        planner.submit(work, noon());
        match planner.plan(noon(), &facts).as_slice() {
            [Decision::Dispatch(dispatch)] => Ok(dispatch.persona),
            [
                Decision::Refuse {
                    reason, retry_at, ..
                },
            ] => Err((*reason, *retry_at)),
            other => panic!("{other:?}"),
        }
    };
    let nobody = Err((Refusal::NoPersona, None));
    // One that fits is not ready now: worth asking again (F107).
    let later = Err((Refusal::NoPersona, Some(noon() + secs(60))));

    // The only firefox, the only one in France, the only one with an http
    // path that is ready.
    assert_eq!(
        served_by(|work| work.engines = vec![Engine::Firefox]),
        Ok(id(1))
    );
    assert_eq!(
        served_by(|work| work.countries = Some(vec!["FR".parse().unwrap()])),
        Ok(id(2))
    );
    assert_eq!(served_by(|work| work.render = Render::Http), Ok(id(2)));
    // A persona of unknown country serves only where any country may; the
    // one in Germany that would is not ready.
    assert_eq!(
        served_by(|work| {
            work.countries = Some(vec!["DE".parse().unwrap()]);
            work.engines = vec![Engine::Chromium];
        }),
        later
    );
    // Nobody at all is in Italy.
    assert_eq!(
        served_by(|work| work.countries = Some(vec!["IT".parse().unwrap()])),
        nobody
    );
    assert_eq!(
        served_by(|work| work.exclude = vec![id(1), id(2)]),
        Ok(id(4))
    );
    // Pinned to one persona: that one or nobody.
    assert_eq!(served_by(|work| work.pin = Some(id(4))), Ok(id(4)));
    assert_eq!(served_by(|work| work.pin = Some(id(0))), later);
    assert_eq!(served_by(|work| work.pin = Some(id(77))), nobody);
    // On the http path (level 1), where every persona that may serve has
    // no http path: it never will be served, and it is told so, not that
    // nobody is there (ADR 0017).
    let browser_only = Err((Refusal::LevelUnavailable, None));
    assert_eq!(
        served_by(|work| {
            work.pin = Some(id(1));
            work.render = Render::Http;
        }),
        browser_only
    );
    assert_eq!(
        served_by(|work| {
            work.engines = vec![Engine::Firefox];
            work.render = Render::Http;
        }),
        browser_only
    );
    // One whose major has a profile but that has no http path for now (it
    // could not gain it at the last start): nobody, not unavailable.
    assert_eq!(
        served_by(|work| {
            work.pin = Some(id(4));
            work.render = Render::Http;
        }),
        nobody
    );
    assert_eq!(
        served_by(|work| {
            work.render = Render::Http;
            work.exclude = vec![id(2)];
        }),
        later
    );
    assert_eq!(
        served_by(|work| {
            work.render = Render::Http;
            work.exclude = vec![id(0), id(2)];
        }),
        nobody
    );
    assert_eq!(served_by(|work| work.engines = Vec::new()), nobody);
}

#[test]
fn a_cooling_persona_is_passed_over_and_waited_for_when_it_is_the_only_one() {
    let mut sim = Sim::new(personas(2));
    let until = noon() + SignedDuration::from_hours(1);
    sim.state(id(0), "example.org").cooldown_until = Some(until);
    sim.takes = Box::new(|_| SignedDuration::from_hours(3));
    sim.submit(work("example.org"));
    sim.settle();
    assert_eq!(sim.log[0].1.persona, id(1));

    // The other persona is busy for hours: the next request waits for the
    // cooldown of the first. One that would rather be refused than wait
    // past ten minutes waits as well, for the busy one: nobody knows before
    // its page ends that it takes so long (follow-up F54).
    sim.submit(work("example.org"));
    let impatient = sim.submit(Work {
        give_up_at: Some(noon() + SignedDuration::from_mins(10)),
        ..work("example.org")
    });
    sim.settle();
    assert_eq!(sim.planner.wake_at(), Some(until));
    assert_eq!(sim.refused, []);

    sim.run_until(until + secs(1));
    assert_eq!(sim.log.len(), 2);
    assert_eq!(sim.log[1].0, until);
    assert_eq!(sim.log[1].1.persona, id(0));
    // Past its ten minutes it is still not refused: both are reading, and
    // the slot of one of them is open.
    assert_eq!(sim.refused, []);
    sim.run_until(noon() + SignedDuration::from_hours(3) + secs(1));
    assert_eq!(sim.log.len(), 3);
    assert_eq!(sim.log[2].1.work, impatient);
    assert_eq!(sim.log[2].0, noon() + SignedDuration::from_hours(3));
    assert_eq!(sim.log[2].1.persona, id(1));
    assert_eq!(sim.refused, []);
    // A cooldown that is over at this very moment does not hold anyone.
    let mut sim = Sim::new(personas(1));
    sim.state(id(0), "example.org").cooldown_until = Some(noon());
    sim.submit(work("example.org"));
    sim.settle();
    assert_eq!(sim.log.len(), 1);
}

#[test]
fn the_daily_cap_counts_the_personas_own_day() {
    let mut tokyo = persona(0);
    tokyo.timezone = "Asia/Tokyo".to_owned();
    let mut sim = Sim::new(vec![tokyo, persona(1)]);
    let capped = PacingProfile {
        daily_cap_per_persona_per_domain: 2,
        ..brisk()
    };
    // Both made two requests at 08:00 UTC today: 17:00 in Tokyo, 10:00 in
    // Berlin. Then it is noon in Berlin and 19:00 in Tokyo: both are at
    // their cap, Tokyo's day ends five hours from now, Berlin's in twelve.
    let earlier = noon() - SignedDuration::from_hours(2);
    for number in 0..2 {
        let zone = sim.views[&id(number)].timezone.clone();
        let state = sim.state(id(number), "example.org");
        state.record_request(earlier, place::local_day(earlier, &zone));
        state.record_request(earlier, place::local_day(earlier, &zone));
    }
    sim.submit(Work {
        pacing: capped,
        ..work("example.org")
    });
    sim.settle();
    assert_eq!(sim.log, []);
    let tokyo_midnight = place::next_local_midnight(noon(), "Asia/Tokyo");
    assert_eq!(tokyo_midnight, noon() + SignedDuration::from_hours(5));
    assert_eq!(sim.planner.wake_at(), Some(tokyo_midnight));

    sim.run_until(tokyo_midnight + secs(1));
    assert_eq!(sim.log.len(), 1);
    assert_eq!(sim.log[0].0, tokyo_midnight);
    assert_eq!(sim.log[0].1.persona, id(0));

    // One below the cap is not at it.
    let mut sim = Sim::new(personas(1));
    let state = sim.state(id(0), "example.org");
    state.record_request(earlier, place::local_day(earlier, "Europe/Berlin"));
    sim.submit(Work {
        pacing: capped,
        ..work("example.org")
    });
    sim.settle();
    assert_eq!(sim.log.len(), 1);
}

#[test]
fn an_open_breaker_refuses_at_once_and_lets_one_trial_through_afterwards() {
    let mut sim = Sim::new(personas(3));
    let until = noon() + SignedDuration::from_mins(30);
    let mut breaker = DomainBreaker::closed("example.org", noon());
    breaker.state = BreakerState::Open;
    breaker.paused_until = Some(until);
    breaker.trips = 1;
    sim.facts
        .entry("example.org".to_owned())
        .or_default()
        .breaker = Some(breaker);

    let paused = sim.submit(sync("example.org"));
    let elsewhere = sim.submit(sync("example.net"));
    sim.settle();
    assert_eq!(
        sim.refused,
        [(noon(), paused, Refusal::DomainPaused, Some(until))]
    );
    // Another domain is not paused.
    assert_eq!(sim.log.len(), 1);
    assert_eq!(sim.log[0].1.work, elsewhere);
    assert!(!sim.log[0].1.trial);

    // The pause is over: the first request is the trial, the second is
    // still refused, and so is a third while the trial is under way. Both
    // are told the same moment, though the second was looked at before the
    // trial was booked (F561).
    sim.now = until;
    sim.takes = Box::new(|_| secs(20));
    let trial = sim.submit(sync("example.org"));
    let second = sim.submit(sync("example.org"));
    sim.settle();
    let third = sim.submit(sync("example.org"));
    sim.settle();
    assert_eq!(sim.log.len(), 2);
    assert_eq!(sim.log[1].1.work, trial);
    assert!(sim.log[1].1.trial);
    let trial_over = Some(until + SignedDuration::from_mins(10));
    assert_eq!(
        sim.refused[1..],
        [
            (until, second, Refusal::DomainPaused, trial_over),
            (until, third, Refusal::DomainPaused, trial_over),
        ]
    );

    // The trial comes back fine: the breaker is closed and work flows.
    sim.run_until(until + secs(21));
    let breaker = sim.facts["example.org"].breaker.clone().unwrap();
    assert_eq!(breaker.state, BreakerState::Closed);
    assert_eq!(breaker.trips, 0);
    sim.submit(sync("example.org"));
    sim.settle();
    assert_eq!(sim.log.len(), 3);
    assert!(!sim.log[2].1.trial);
}

#[test]
fn a_domain_never_has_more_in_flight_than_its_profile_allows() {
    let mut sim = Sim::new(personas(4));
    sim.takes = Box::new(|_| secs(30));
    let narrow = PacingProfile {
        domain_concurrency: 1,
        ..brisk()
    };
    let first = sim.submit(Work {
        pacing: narrow,
        ..sync("example.org")
    });
    let second = sim.submit(Work {
        pacing: narrow,
        ..sync("example.org")
    });
    let other = sim.submit(Work {
        pacing: narrow,
        ..sync("example.net")
    });
    sim.settle();

    // The second request of the domain waits for the first to end; the
    // other domain is not held up by it.
    let left: Vec<Ticket> = sim.log.iter().map(|(_, dispatch)| dispatch.work).collect();
    assert_eq!(left, [first]);
    sim.run_until(noon() + secs(29));
    let left: Vec<Ticket> = sim.log.iter().map(|(_, dispatch)| dispatch.work).collect();
    assert_eq!(left, [first, other]);

    sim.run_until(noon() + secs(31));
    assert_eq!(sim.log.len(), 3);
    assert_eq!(sim.log[2].1.work, second);
    assert_eq!(sim.log[2].0, noon() + secs(30));
    // It is the visitor's: the persona of the first page, whose slot has
    // long been open.
    assert_eq!(sim.log[2].1.persona, sim.log[0].1.persona);
}

#[test]
fn a_domain_never_gets_more_requests_a_minute_than_its_profile_allows() {
    let mut sim = Sim::new(personas(6));
    sim.takes = Box::new(|_| millis(200));
    let slow = PacingProfile {
        domain_rpm: 4,
        ..brisk()
    };
    for _ in 0..11 {
        sim.submit(Work {
            pacing: slow,
            ..work("example.org")
        });
    }

    sim.run_until(noon() + secs(200));

    assert_eq!(sim.log.len(), 11);
    let starts: Vec<Timestamp> = sim.log.iter().map(|(at, _)| *at).collect();
    for (index, start) in starts.iter().enumerate() {
        let in_window = starts[index..]
            .iter()
            .filter(|at| **at - *start < SignedDuration::from_mins(1))
            .count();
        assert!(
            in_window <= 4,
            "{in_window} requests in the minute from {start}"
        );
    }
    // The fifth request leaves the moment the first is a minute old.
    assert_eq!(starts[4], starts[0] + SignedDuration::from_mins(1));
    assert_eq!(starts[8], starts[4] + SignedDuration::from_mins(1));
}

#[test]
fn the_global_caps_hold_work_until_an_attempt_ends() {
    // Six browser sessions in all, three per engine; twenty personas, ten
    // of each engine.
    let mut sim = Sim::new(personas(20));
    sim.takes = Box::new(|_| secs(100));
    for number in 0..9 {
        sim.submit(sync(&format!("site{number}.test")));
    }
    sim.run_until(noon() + secs(60));

    assert_eq!(sim.log.len(), 6);
    assert_eq!(sim.planner.in_flight(Render::Browser), 6);
    let by_engine = |engine| {
        sim.log
            .iter()
            .filter(|(_, dispatch)| sim.views[&dispatch.persona].engine == engine)
            .count()
    };
    assert_eq!(by_engine(Engine::Chromium), 3);
    assert_eq!(by_engine(Engine::Firefox), 3);
    assert_eq!(sim.planner.depth(Priority::Sync), 3);
    // The http path has its own cap and is not held by the browsers.
    for number in 0..25 {
        sim.submit(Work {
            render: Render::Http,
            ..sync(&format!("api{number}.test"))
        });
    }
    sim.run_until(noon() + secs(90));
    assert_eq!(sim.planner.in_flight(Render::Http), 14);
    assert_eq!(sim.planner.in_flight(Render::Browser), 6);

    // When the first browser attempts end, the waiting ones leave.
    sim.run_until(noon() + secs(160));
    assert_eq!(
        sim.log
            .iter()
            .filter(|(_, dispatch)| dispatch.render == Render::Browser)
            .count(),
        9
    );
}

#[test]
fn only_chromium_personas_means_only_three_browser_sessions() {
    let chromium: Vec<PersonaView> = (0..10).map(|number| persona(number * 2)).collect();
    let mut sim = Sim::new(chromium);
    sim.takes = Box::new(|_| secs(100));
    for number in 0..5 {
        sim.submit(sync(&format!("site{number}.test")));
    }

    sim.run_until(noon() + secs(60));

    assert_eq!(sim.log.len(), 3);
    assert_eq!(sim.planner.in_flight(Render::Browser), 3);
}

#[test]
fn a_persona_makes_one_attempt_at_a_time() {
    let mut sim = Sim::new(personas(1));
    sim.takes = Box::new(|_| secs(40));
    sim.submit(sync("one.test"));
    sim.submit(sync("two.test"));
    sim.settle();

    assert_eq!(sim.log.len(), 1);
    // Nothing to wake up for: only the attempt's end changes anything.
    assert_eq!(sim.planner.wake_at(), None);
    sim.run_until(noon() + secs(41));
    assert_eq!(sim.log.len(), 2);
    assert_eq!(sim.log[1].0, noon() + secs(40));
}

#[test]
fn the_work_of_a_domain_stays_with_its_visitor() {
    let mut sim = Sim::new(personas(8));
    sim.takes = Box::new(|_| millis(400));
    // Pages are asked for one at a time, twenty seconds apart.
    sim.run(noon() + secs(400), secs(20), |sim| {
        sim.submit(work("example.org"));
    });

    assert_eq!(sim.log.len(), 20);
    let visitor = sim.log[0].1.persona;
    assert!(
        sim.log
            .iter()
            .all(|(_, dispatch)| dispatch.persona == visitor)
    );
    assert!(sim.log[0].1.starts_visit);
    assert!(
        sim.log[1..]
            .iter()
            .all(|(_, dispatch)| !dispatch.starts_visit)
    );
    let pages: Vec<u32> = sim
        .log
        .iter()
        .map(|(_, dispatch)| dispatch.page_of_visit)
        .collect();
    assert_eq!(pages, (1..=20).collect::<Vec<u32>>());
    assert_eq!(sim.planner.visitors("example.org", sim.now), 1);
    // Ten minutes without a page: the visit is over, the seat is free.
    assert_eq!(
        sim.planner.visitors(
            "example.org",
            sim.log[19].0 + SignedDuration::from_mins(10) - secs(1)
        ),
        1
    );
    assert_eq!(
        sim.planner
            .visitors("example.org", sim.log[19].0 + SignedDuration::from_mins(10)),
        0
    );
    sim.now += SignedDuration::from_mins(11);
    sim.submit(work("example.org"));
    sim.settle();
    assert!(sim.log[20].1.starts_visit);
    assert_eq!(sim.log[20].1.page_of_visit, 1);
}

#[test]
fn a_job_waits_for_the_visitors_gap_and_a_deep_queue_brings_more_visitors() {
    let mut sim = Sim::new(personas(8));
    sim.takes = Box::new(|_| millis(400));
    let three = PacingProfile {
        domain_concurrency: 3,
        ..brisk()
    };
    let job = || Work {
        pacing: three,
        ..work("example.org")
    };
    sim.submit(job());
    sim.settle();
    let first = sim.log[0].clone();

    // One more page: the visitor's, when its gap is over.
    sim.now += millis(500);
    sim.submit(job());
    sim.settle();
    assert_eq!(sim.log.len(), 1);
    assert_eq!(sim.planner.wake_at(), Some(first.1.next_slot));
    sim.run_until(first.1.next_slot + millis(1));
    assert_eq!(sim.log.len(), 2);
    assert_eq!(sim.log[1].1.persona, first.1.persona);

    // Ten pages at once: the visitor takes the first when its gap is
    // over, two more personas join, and nobody else.
    for _ in 0..10 {
        sim.submit(job());
    }
    sim.run_until(sim.now + secs(60));
    let visitors: BTreeSet<PersonaId> = sim.log.iter().map(|(_, d)| d.persona).collect();
    assert_eq!(visitors.len(), 3);
    assert_eq!(sim.log.len(), 12);
    assert_eq!(sim.planner.visitors("example.org", sim.now), 3);
    // Each of them paces itself: no page before the slot of the one before.
    for persona in visitors {
        let own = sim.starts_of(persona);
        for pair in own.windows(2) {
            assert!(pair[1].0 >= pair[0].1.next_slot);
        }
    }
}

#[test]
fn a_sync_request_does_not_wait_for_a_visitors_break() {
    // Every page ends a burst: after each the visitor is on a break of a
    // minute.
    let breaks = PacingProfile {
        burst_pages: IntRange { min: 1, max: 1 },
        burst_break_ms: Distribution::Uniform(Uniform {
            min: 60_000.0,
            max: 60_000.0,
        }),
        domain_concurrency: 1,
        ..brisk()
    };
    let mut sim = Sim::new(personas(4));
    sim.takes = Box::new(|_| millis(400));
    sim.submit(Work {
        pacing: breaks,
        ..work("example.org")
    });
    sim.settle();
    let visitor = sim.log[0].1.persona;
    assert!(sim.log[0].1.ends_burst);
    let back = sim.log[0].1.next_slot;
    assert!(back - noon() > secs(60));

    // A job waits for the visitor although others are free: the domain has
    // one seat.
    sim.now += secs(10);
    sim.submit(Work {
        pacing: breaks,
        ..work("example.org")
    });
    sim.settle();
    assert_eq!(sim.log.len(), 1);
    assert_eq!(sim.planner.wake_at(), Some(back));

    // A synchronous request does not: another persona starts a visit.
    sim.submit(Work {
        pacing: breaks,
        ..sync("example.org")
    });
    sim.settle();
    assert_eq!(sim.log.len(), 2);
    assert_ne!(sim.log[1].1.persona, visitor);
    assert!(sim.log[1].1.starts_visit);

    // A break that is nearly over is waited for, by a sync request too.
    let mut sim = Sim::new(personas(4));
    sim.takes = Box::new(|_| millis(400));
    sim.submit(Work {
        pacing: breaks,
        ..work("example.org")
    });
    sim.settle();
    let back = sim.log[0].1.next_slot;
    sim.now = back - secs(4);
    sim.submit(Work {
        pacing: breaks,
        ..sync("example.org")
    });
    sim.settle();
    assert_eq!(sim.log.len(), 1);
    sim.run_until(back + millis(1));
    assert_eq!(sim.log.len(), 2);
    assert_eq!(sim.log[1].1.persona, sim.log[0].1.persona);
    assert_eq!(sim.log[1].0, back);
}

#[test]
fn a_new_visitor_is_the_one_with_the_best_score() {
    let facts = |sim: &mut Sim| {
        // Persona 0 visited the domain twenty minutes ago; persona 1 an
        // hour and a minute ago, and it went well; persona 2 never did.
        let recent = noon() - SignedDuration::from_mins(20);
        sim.state(id(0), "example.org").last_request_at = Some(recent);
        let long_ago = noon() - SignedDuration::from_mins(61);
        let state = sim.state(id(1), "example.org");
        state.last_request_at = Some(long_ago);
        state.last_outcome = Some(Outcome::Ok);
    };
    // No visit in the last hour and a success before: persona 1.
    let mut sim = Sim::new(personas(3));
    facts(&mut sim);
    sim.submit(work("example.org"));
    sim.settle();
    assert_eq!(sim.log[0].1.persona, id(1));

    // A country the request prefers outweighs a recent visit: three
    // points against two.
    let mut french = persona(0);
    french.country = "FR".parse().ok();
    let mut sim = Sim::new(vec![french, persona(2)]);
    sim.state(id(0), "example.org").last_request_at = Some(noon() - SignedDuration::from_mins(20));
    sim.submit(Work {
        prefer_countries: vec!["FR".parse::<CountryCode>().unwrap()],
        ..work("example.org")
    });
    sim.settle();
    assert_eq!(sim.log[0].1.persona, id(0));

    // A visit exactly an hour ago is no longer in the last hour.
    let mut sim = Sim::new(personas(2));
    sim.state(id(0), "example.org").last_request_at = Some(noon() - SignedDuration::from_hours(1));
    sim.state(id(0), "example.org").last_outcome = Some(Outcome::Ok);
    sim.state(id(1), "example.org").last_request_at =
        Some(noon() - SignedDuration::from_hours(1) + secs(1));
    sim.state(id(1), "example.org").last_outcome = Some(Outcome::Ok);
    sim.submit(work("example.org"));
    sim.settle();
    assert_eq!(sim.log[0].1.persona, id(0));
}

#[test]
fn the_least_loaded_persona_is_preferred_and_equals_take_turns() {
    // Persona 0 worked on other domains in the last minutes; 1 and 2 did
    // not.
    let mut sim = Sim::new(personas(3));
    sim.takes = Box::new(|_| millis(100));
    for number in 0..3 {
        sim.submit(Work {
            pin: Some(id(0)),
            ..work(&format!("warm{number}.test"))
        });
    }
    sim.run_until(noon() + secs(30));
    assert_eq!(sim.log.len(), 3);
    let mut chosen: BTreeMap<PersonaId, u32> = BTreeMap::new();
    for number in 0..40 {
        sim.submit(work(&format!("fresh{number}.test")));
        sim.run_until(sim.now + secs(5));
        *chosen.entry(sim.log.last().unwrap().1.persona).or_default() += 1;
    }
    // The first requests go to the two idle ones; later the loads are
    // alike and everyone takes a turn.
    assert_ne!(sim.log[3].1.persona, id(0));
    assert_ne!(sim.log[4].1.persona, id(0));
    assert_eq!(chosen.len(), 3);
    assert!(chosen.values().all(|count| *count >= 8), "{chosen:?}");

    // Ten minutes later the load is forgotten.
    sim.now += SignedDuration::from_mins(11);
    let mut rested: BTreeSet<PersonaId> = BTreeSet::new();
    for number in 0..12 {
        sim.submit(work(&format!("later{number}.test")));
        sim.settle();
        rested.insert(sim.log.last().unwrap().1.persona);
        sim.now += SignedDuration::from_mins(11);
    }
    assert_eq!(rested.len(), 3);
}

#[test]
fn a_retry_avoids_the_network_of_the_persona_that_was_blocked() {
    // Personas 0 and 1 share a /24, 2 shares only the autonomous system
    // with them, 3 shares nothing.
    let mut views = personas(4);
    let address = |last| Some(IpAddr::V4(Ipv4Addr::new(203, 0, 113, last)));
    views[0].network = Network::of(address(10), Some("AS64500"));
    views[1].network = Network::of(address(20), Some("AS64500"));
    views[2].network = Network::of(
        Some(IpAddr::V4(Ipv4Addr::new(203, 0, 114, 1))),
        Some("AS64500"),
    );
    let blocked_on = views[0].network.clone();
    let retry = |views: &[PersonaView]| {
        let mut sim = Sim::new(views.to_vec());
        sim.submit(Work {
            exclude: vec![id(0)],
            avoid: vec![blocked_on.clone()],
            ..work("example.org")
        });
        sim.settle();
        sim.log[0].1.persona
    };

    assert_eq!(retry(&views), id(3));
    // Without the stranger: the one outside the /24.
    assert_eq!(retry(&views[..3]), id(2));
    // Only the neighbour is left: it serves.
    assert_eq!(retry(&views[..2]), id(1));
}

#[test]
fn starts_that_no_pacing_timed_are_kept_apart() {
    let mut sim = Sim::new(personas(20));
    sim.takes = Box::new(|_| secs(2));
    // Twenty requests for twenty domains in the same instant, on the http
    // path, where nothing else limits them.
    for number in 0..20 {
        sim.submit(Work {
            render: Render::Http,
            ..sync(&format!("site{number}.test"))
        });
    }
    sim.run_until(noon() + secs(120));

    assert_eq!(sim.log.len(), 20);
    let starts: Vec<Timestamp> = sim.log.iter().map(|(at, _)| *at).collect();
    assert_eq!(starts[0], noon());
    let gaps: Vec<i64> = starts
        .windows(2)
        .map(|pair| in_millis(pair[1] - pair[0]))
        .collect();
    // Never closer than the shortest pause at the fastest persona's pace,
    // and not all the same.
    assert!(gaps.iter().all(|gap| *gap >= 120), "{gaps:?}");
    assert!(gaps.iter().collect::<BTreeSet<_>>().len() >= 18, "{gaps:?}");
    let mut sorted = gaps.clone();
    sorted.sort_unstable();
    let median = percentile(&sorted, 0.5);
    assert!((450..1000).contains(&median), "{median}");
    // Everyone had left within half a minute.
    assert!(starts[19] - starts[0] < secs(40));
    let distinct: BTreeSet<PersonaId> = sim.log.iter().map(|(_, d)| d.persona).collect();
    assert_eq!(distinct.len(), 20);
}

#[test]
fn a_page_timed_by_the_personas_own_slot_is_not_delayed_by_others() {
    let mut sim = Sim::new(personas(2));
    sim.takes = Box::new(|_| millis(200));
    // Persona 0 visits one domain, page after page.
    for _ in 0..3 {
        sim.submit(Work {
            pin: Some(id(0)),
            ..work("paced.test")
        });
    }
    sim.settle();
    let slot = sim.log[0].1.next_slot;
    // A moment before its second page is due, persona 1 starts somewhere
    // else.
    sim.run_until(slot - millis(50));
    sim.submit(Work {
        pin: Some(id(1)),
        ..work("other.test")
    });
    sim.run_until(slot + secs(20));

    let second = sim.starts_of(id(0))[1];
    // The second page leaves on its slot, 50 ms after the other persona's
    // start, although that is closer than any drawn pause.
    assert_eq!(second.0, slot);
    assert_eq!(sim.starts_of(id(1))[0].0, slot - millis(50));
}

#[test]
fn at_night_a_job_waits_for_the_morning_and_a_sync_request_wakes_one_persona_for_one_page() {
    // 03:00 in Berlin.
    let night = "2026-07-14T01:00:00Z".parse::<Timestamp>().unwrap();
    let rules = day_rules();
    let prefer = |priority| Work {
        priority,
        active_hours: ActiveHoursMode::Prefer,
        ..work("example.org")
    };
    let mut sim = Sim::new(personas(3));
    sim.now = night;
    assert!(
        sim.views
            .values()
            .all(|view| !day::awake(&view.seed, night, &view.timezone, &rules))
    );

    // The job waits until the first of them gets up.
    sim.submit(prefer(Priority::Job));
    sim.settle();
    assert_eq!(sim.log, []);
    let first_up = sim
        .views
        .values()
        .map(|view| day::next_up(&view.seed, night, &view.timezone, &rules))
        .min()
        .unwrap();
    assert_eq!(sim.planner.wake_at(), Some(first_up));

    // A synchronous request is answered: one persona is woken, reads the
    // one page, and is not visiting afterwards.
    sim.submit(prefer(Priority::Sync));
    sim.settle();
    assert_eq!(sim.log.len(), 1);
    assert!(sim.log[0].1.woken);
    assert!(sim.log[0].1.ends_visit);
    assert_eq!(sim.planner.visitors("example.org", night + secs(1)), 0);

    // In the morning the job leaves, on the persona that is up.
    sim.run_until(first_up + secs(1));
    assert_eq!(sim.log.len(), 2);
    assert_eq!(sim.log[1].0, first_up);
    assert!(!sim.log[1].1.woken);
    let early_bird = &sim.views[&sim.log[1].1.persona];
    assert!(day::awake(
        &early_bird.seed,
        first_up,
        &early_bird.timezone,
        &rules
    ));
}

#[test]
fn enforced_hours_hold_sync_requests_too_and_ignored_hours_hold_nothing() {
    let night = "2026-07-14T01:00:00Z".parse::<Timestamp>().unwrap();
    let rules = day_rules();
    let at_night = |mode, give_up_at| {
        let mut sim = Sim::new(personas(3));
        sim.now = night;
        sim.submit(Work {
            active_hours: mode,
            give_up_at,
            ..sync("example.org")
        });
        sim.settle();
        sim
    };
    let first_up = personas(3)
        .iter()
        .map(|view| day::next_up(&view.seed, night, &view.timezone, &rules))
        .min()
        .unwrap();

    let enforced = at_night(ActiveHoursMode::Enforce, None);
    assert_eq!(enforced.log, []);
    assert_eq!(enforced.planner.wake_at(), Some(first_up));
    // With three minutes of patience it is refused, with the time to come
    // back at.
    let refused = at_night(
        ActiveHoursMode::Enforce,
        Some(night + SignedDuration::from_mins(3)),
    );
    assert_eq!(refused.refused.len(), 1);
    assert_eq!(
        (refused.refused[0].2, refused.refused[0].3),
        (Refusal::NoPersona, Some(first_up))
    );

    let ignored = at_night(ActiveHoursMode::Ignore, None);
    assert_eq!(ignored.log.len(), 1);
    assert!(!ignored.log[0].1.woken);
    assert!(!ignored.log[0].1.ends_visit);

    // A persona that is awake is taken before a sleeper, in Tokyo it is
    // ten in the morning.
    let mut tokyo = persona(2);
    tokyo.timezone = "Asia/Tokyo".to_owned();
    let mut sim = Sim::new(vec![persona(0), persona(1), tokyo]);
    sim.now = night;
    for _ in 0..10 {
        sim.submit(Work {
            active_hours: ActiveHoursMode::Prefer,
            ..sync(&format!("site{}.test", sim.log.len()))
        });
        sim.run_until(sim.now + secs(5));
    }
    assert_eq!(sim.log.len(), 10);
    assert!(
        sim.log
            .iter()
            .all(|(_, dispatch)| dispatch.persona == id(2))
    );
    assert!(sim.log.iter().all(|(_, dispatch)| !dispatch.woken));
}

#[test]
fn a_retry_is_not_made_before_its_pause_is_over() {
    let mut sim = Sim::new(personas(2));
    let after = noon() + secs(6);
    sim.submit(Work {
        not_before: Some(after),
        ..sync("example.org")
    });
    sim.settle();
    assert_eq!(sim.log, []);
    assert_eq!(sim.planner.wake_at(), Some(after));

    sim.run_until(after + secs(1));
    assert_eq!(sim.log.len(), 1);
    assert_eq!(sim.log[0].0, after);
    assert_eq!(sim.log[0].1.waited, secs(6));
}

#[test]
fn a_retry_waits_a_drawn_pause_at_the_pace_of_the_persona_that_makes_it() {
    let pause = Lognormal {
        median: 6000.0,
        p95: 20_000.0,
        min: Some(2000.0),
        max: None,
    };
    let seed = Seed::from_u64(41);
    let retried_by = |number: u8| {
        let mut sim = Sim::new(vec![persona(number)]);
        sim.submit(Work {
            retry_pause: Some(RetryPause { pause, seed }),
            ..sync("example.org")
        });
        sim.settle();
        assert_eq!(sim.log, []);
        let wake = sim.planner.wake_at().unwrap();
        sim.run_until(wake + secs(1));
        assert_eq!(sim.log.len(), 1);
        assert_eq!(sim.log[0].0, wake);
        // The breaker's rules travel with the attempt.
        assert_eq!(sim.log[0].1.breaker.threshold, 5);
        assert_eq!(sim.log[0].1.breaker.pause, StdDuration::from_mins(30));
        assert_eq!(sim.log[0].1.breaker.max_pause, StdDuration::from_hours(6));
        assert_eq!(
            sim.log[0].1.breaker.trial_timeout,
            StdDuration::from_mins(10)
        );
        (wake - noon(), pacing_factor(&persona(number).seed))
    };

    let (first, first_factor) = retried_by(0);
    let (second, second_factor) = retried_by(1);
    // Never under two seconds, and the same draw is longer for the slower
    // of two personas.
    assert!(first > secs(2) && second > secs(2), "{first} {second}");
    assert_ne!(first, second);
    assert_eq!(first > second, first_factor > second_factor);
    assert_eq!(
        first,
        SignedDuration::try_from(crate::schedule::retry::retry_pause(
            &pause,
            first_factor,
            &seed
        ))
        .unwrap()
    );
}

#[test]
fn three_server_errors_in_a_row_pause_the_domain_and_a_good_answer_ends_the_pause() {
    let mut sim = Sim::new(personas(8));
    sim.takes = Box::new(|_| secs(1));
    sim.ends = Box::new(|_, at| {
        if at < noon() + secs(60) {
            Outcome::ProviderError
        } else {
            Outcome::Ok
        }
    });
    // A request every five seconds.
    sim.run(noon() + secs(200), secs(5), |sim| {
        sim.submit(sync("example.org"));
    });

    let starts: Vec<i64> = sim
        .log
        .iter()
        .map(|(at, _)| (*at - noon()).as_secs())
        .collect();
    // Three errors (at 1, 6 and 11 s) pause the domain for 30 s; what
    // queued up meanwhile leaves when the pause is over; the fourth error
    // pauses it for 60 s more; then the site answers and nothing holds
    // any more.
    assert_eq!(&starts[..3], [0, 5, 10]);
    assert_eq!(starts[3], 41);
    assert!(starts[4..].iter().all(|at| *at >= 41));
    assert_eq!(sim.planner.server_error_pause("never.test", noon()), None);
    // No persona was cooled and no breaker counted anything.
    assert!(sim.facts["example.org"].breaker.is_none());
    assert!(
        sim.facts["example.org"]
            .states
            .values()
            .all(|state| state.cooldown_until.is_none())
    );
    let last = sim.log.last().unwrap().0;
    assert!(last > noon() + secs(180));
    assert_eq!(sim.planner.server_error_pause("example.org", last), None);
}

#[test]
fn work_for_a_domain_that_is_down_waits_for_the_end_of_its_pause() {
    let mut sim = Sim::new(personas(1));
    sim.takes = Box::new(|_| secs(1));
    sim.ends = Box::new(|_, _| Outcome::Timeout);
    for _ in 0..4 {
        sim.submit(sync("example.org"));
    }
    // Three timeouts in a row, each a few seconds after the one before.
    sim.run_until(noon() + secs(20));
    assert_eq!(sim.log.len(), 3);
    let third = sim.ended[2].0;

    assert_eq!(
        sim.planner.server_error_pause("example.org", sim.now),
        Some(third + secs(30))
    );
    assert_eq!(sim.planner.wake_at(), Some(third + secs(30)));
    assert_eq!(
        sim.planner
            .server_error_pause("example.org", third + secs(30)),
        None
    );
    sim.run_until(third + secs(32));
    assert_eq!(sim.log.len(), 4);
    assert_eq!(sim.log[3].0, third + secs(30));

    // A request that would rather not wait that long is refused with the
    // time to come back at, and with what holds it: the site's own pause,
    // not a persona (QA round three, level0-02). A plain client of level 0,
    // which needs no persona, is told the same.
    let fourth = sim.ended[3].0;
    let impatient = sim.submit(Work {
        give_up_at: Some(sim.now + secs(10)),
        ..sync("example.org")
    });
    let plain = sim.submit(Work {
        plain: true,
        give_up_at: Some(sim.now + secs(10)),
        ..sync("example.org")
    });
    sim.settle();
    assert_eq!(
        sim.refused,
        [
            (
                sim.now,
                impatient,
                Refusal::ServerErrors,
                Some(fourth + secs(60))
            ),
            (
                sim.now,
                plain,
                Refusal::ServerErrors,
                Some(fourth + secs(60))
            )
        ]
    );
}

#[test]
fn a_block_ends_the_visit_of_the_persona_that_was_blocked() {
    let mut sim = Sim::new(personas(3));
    sim.takes = Box::new(|_| secs(1));
    sim.ends = Box::new(|dispatch, _| {
        if dispatch.page_of_visit == 2 && dispatch.persona == id(0) {
            Outcome::Forbidden
        } else {
            Outcome::Ok
        }
    });
    for _ in 0..2 {
        sim.submit(Work {
            pin: Some(id(0)),
            ..work("example.org")
        });
    }
    sim.run_until(noon() + secs(20));
    assert_eq!(sim.log.len(), 2);
    assert_eq!(sim.ended[1].2, Outcome::Forbidden);

    // It is not visiting any more, and it cools: the next page is another
    // persona's, at once.
    assert_eq!(sim.planner.visitors("example.org", sim.now), 0);
    sim.submit(work("example.org"));
    sim.settle();
    assert_eq!(sim.log.len(), 3);
    assert_ne!(sim.log[2].1.persona, id(0));
    assert!(sim.log[2].1.starts_visit);
}

#[test]
fn the_managers_own_work_takes_a_free_session_and_comes_last() {
    let mut planner = Planner::new(rules(), Seed::from_u64(1));
    planner.set_personas(personas(8));
    let facts = facts_for(&["a.test", "b.test", "c.test", "d.test", "e.test", "f.test"]);
    let done = Completion {
        courtesy: Courtesy::NotTheSite,
        blocked: false,
        proxy_failed: false,
    };

    assert_eq!(planner.reserve(id(99), true), Err(Held::UnknownPersona));
    let own = planner.reserve(id(0), true).unwrap();
    assert_eq!(planner.in_flight(Render::Browser), 1);
    // The persona is taken: for the manager and for real work alike.
    assert_eq!(planner.reserve(id(0), true), Err(Held::PersonaBusy));
    planner.submit(
        Work {
            pin: Some(id(0)),
            ..sync("a.test")
        },
        noon(),
    );
    assert_eq!(planner.plan(noon(), &facts), []);
    assert!(planner.complete(own, noon(), done));
    assert_eq!(planner.in_flight(Render::Browser), 0);
    assert_eq!(dispatched(&planner.plan(noon(), &facts)).len(), 1);

    // Chromium has three sessions: persona 0 holds one, 2 and 4 take the
    // others, 6 finds none.
    let second = planner.reserve(id(2), true).unwrap();
    planner.reserve(id(4), true).unwrap();
    assert_eq!(planner.reserve(id(6), true), Err(Held::NoSlot));
    // Firefox has room: but once work waits for a browser, the manager
    // leaves the last session of an engine to it.
    planner.reserve(id(1), true).unwrap();
    planner.submit(sync("b.test"), noon() + secs(30));
    assert_eq!(planner.depth(Priority::Sync), 1);
    planner.reserve(id(3), true).unwrap();
    assert_eq!(planner.reserve(id(5), true), Err(Held::NoSlot));
    assert_eq!(planner.in_flight(Render::Browser), 5);
    // The waiting request takes the session that was left.
    let decisions = planner.plan(noon() + secs(30), &facts);
    assert_eq!(dispatched(&decisions).len(), 1);
    assert_eq!(planner.in_flight(Render::Browser), 6);
    assert_eq!(planner.reserve(id(6), true), Err(Held::NoSlot));
    assert!(planner.complete(second, noon(), done));
    assert_eq!(planner.in_flight(Render::Browser), 5);
}

#[test]
fn work_that_is_cancelled_never_leaves() {
    let mut planner = Planner::new(rules(), Seed::from_u64(1));
    planner.set_personas(personas(1));
    let ticket = planner.submit(sync("example.org"), noon());

    assert!(planner.cancel(ticket));
    assert!(!planner.cancel(ticket));
    assert_eq!(planner.depth(Priority::Sync), 0);
    assert_eq!(planner.plan(noon(), &facts_for(&["example.org"])), []);
}

#[test]
fn a_persona_that_is_gone_is_forgotten_with_its_pacing() {
    let mut sim = Sim::new(personas(2));
    sim.takes = Box::new(|_| secs(1));
    sim.submit(Work {
        pin: Some(id(0)),
        ..work("example.org")
    });
    sim.run_until(noon() + secs(2));
    assert_eq!(sim.planner.visitors("example.org", sim.now), 1);

    sim.planner.set_personas([persona(1)]);

    assert_eq!(sim.planner.visitors("example.org", sim.now), 0);
    sim.submit(Work {
        pin: Some(id(0)),
        ..sync("example.org")
    });
    sim.settle();
    assert_eq!(sim.refused.len(), 1);
    assert_eq!(sim.refused[0].2, Refusal::NoPersona);
    // The other persona still serves.
    sim.submit(sync("example.org"));
    sim.settle();
    assert_eq!(sim.log.last().unwrap().1.persona, id(1));
}

#[test]
fn a_change_of_pacing_starts_the_personas_cadence_anew() {
    let mut sim = Sim::new(personas(1));
    sim.takes = Box::new(|_| millis(100));
    sim.submit(work("example.org"));
    sim.settle();
    let first = sim.log[0].1.clone();

    sim.run_until(first.next_slot);
    let slow = PacingProfile {
        gap_ms: Distribution::Uniform(Uniform {
            min: 50_000.0,
            max: 50_000.0,
        }),
        ..brisk()
    };
    sim.submit(Work {
        pacing: slow,
        ..work("example.org")
    });
    sim.settle();

    let second = &sim.log[1].1;
    assert_ne!(second.pacing_seed, first.pacing_seed);
    assert_eq!(second.next_slot - sim.log[1].0, secs(50));
}

#[test]
fn refusal_names_are_the_reasons_callers_get() {
    crate::macros::test_support::assert_string_enum(
        Refusal::ALL,
        Refusal::as_str,
        &[
            "egress_unsafe",
            "bandwidth_exhausted",
            "domain_paused",
            "no_persona",
            "shutting_down",
            "plain_exit_unavailable",
            "server_errors",
            "level_unavailable",
            "known_as_plain_exit",
            "store",
        ],
    );
}

// --- Whole days ----------------------------------------------------------

/// How long a browser attempt takes: between 12 and 55 seconds, drawn from
/// the attempt itself so that a run replays.
fn browsing(dispatch: &Dispatch) -> SignedDuration {
    let seed = Seed::derive(
        "sim-duration",
        &[
            dispatch.pacing_seed.as_bytes(),
            &dispatch.next_slot.as_millisecond().to_le_bytes(),
        ],
    );
    #[allow(clippy::cast_possible_truncation)]
    let millis_taken = seed.rng().uniform(12_000.0, 55_000.0) as i64;
    millis(millis_taken)
}

#[test]
fn on_the_http_path_the_pace_is_the_profiles_at_the_personas_own_factor() {
    // One persona, always work waiting, fetches that take 300 ms: the
    // time from one request to the next is exactly the wait that was
    // drawn, and the waits are the profile's.
    let view = persona(0);
    let factor = pacing_factor(&view.seed);
    let mut sim = Sim::new(vec![view]);
    let job = || Work {
        render: Render::Http,
        pacing: bare(),
        ..work("example.org")
    };
    sim.run_fed(
        noon() + SignedDuration::from_hours(48),
        SignedDuration::from_hours(1),
        |sim| {
            if sim.planner.depth(Priority::Job) == 0 {
                sim.submit(job());
            }
        },
    );

    assert!(sim.log.len() > 8000, "{}", sim.log.len());
    let mut inside = Vec::new();
    let mut breaks = Vec::new();
    let mut burst = 0_u32;
    let mut bursts = BTreeSet::new();
    for pair in sim.log.windows(2) {
        let drawn = pair[0].1.next_slot - pair[0].0;
        // Start to start is the wait that was drawn, to the millisecond.
        assert_eq!(pair[1].0 - pair[0].0, drawn);
        burst += 1;
        if pair[0].1.ends_burst {
            breaks.push(in_millis(drawn));
            bursts.insert(burst);
            burst = 0;
        } else {
            inside.push(in_millis(drawn));
        }
    }
    inside.sort_unstable();
    breaks.sort_unstable();

    // Inside a burst: the shifted log-normal of `human`, median 4.5 s and
    // p95 15 s at this persona's pace, never at or below the floor.
    assert!(inside[0] > 1500, "{}", inside[0]);
    let within = |value: i64, target: f64, tolerance: f64| {
        #[allow(clippy::cast_precision_loss)]
        let value = value as f64;
        (value - target).abs() < target * tolerance
    };
    let median = percentile(&inside, 0.5);
    let p95 = percentile(&inside, 0.95);
    assert!(
        within(median, 4500.0 * factor, 0.04),
        "{median} at {factor}"
    );
    assert!(within(p95, 15_000.0 * factor, 0.07), "{p95} at {factor}");
    // Bursts of 4 to 14 pages, every length of them, each ended by a
    // break of about a minute on top of the gap.
    assert_eq!(bursts, (4..=14).collect::<BTreeSet<u32>>());
    let break_median = percentile(&breaks, 0.5);
    assert!(
        within(break_median, 66_500.0 * factor, 0.12),
        "{break_median} at {factor}"
    );
    assert!(breaks[0] > 1500);
    // No visits in this profile: the persona never leaves.
    assert!(sim.log.iter().all(|(_, dispatch)| !dispatch.ends_visit));
    assert_eq!(
        sim.log
            .iter()
            .filter(|(_, dispatch)| dispatch.starts_visit)
            .count(),
        1
    );
}

#[test]
fn on_the_browser_path_the_gap_is_a_floor_under_the_time_on_the_page() {
    let mut sim = Sim::new(vec![persona(0)]);
    sim.takes = Box::new(|_| secs(35));
    sim.run_fed(
        noon() + SignedDuration::from_hours(12),
        SignedDuration::from_hours(1),
        |sim| {
            if sim.planner.depth(Priority::Job) == 0 {
                sim.submit(Work {
                    pacing: bare(),
                    ..work("example.org")
                });
            }
        },
    );

    assert!(sim.log.len() > 800, "{}", sim.log.len());
    let mut floor_held = 0;
    for pair in sim.log.windows(2) {
        let drawn = pair[0].1.next_slot - pair[0].0;
        let between = pair[1].0 - pair[0].0;
        // The next page starts when the page is done and the gap is over,
        // whichever is later; the page is dwelt on once.
        assert_eq!(between, drawn.max(secs(35)));
        if drawn > secs(35) {
            floor_held += 1;
        }
    }
    // The gap is usually over long before the page is: it only holds
    // after a burst, and now and then inside one.
    #[allow(clippy::cast_precision_loss)]
    let share = f64::from(floor_held) / sim.log.len() as f64;
    assert!((0.05..0.2).contains(&share), "{share}");
}

/// Twenty personas, one domain with work always waiting, the shipped
/// `human` profile with its visits, from nine in the morning for thirteen
/// hours.
fn a_day_on_one_domain() -> Sim {
    let mut sim = Sim::new(personas(20));
    sim.now = "2026-07-14T07:00:00Z".parse::<Timestamp>().unwrap();
    sim.takes = Box::new(browsing);
    let end = sim.now + SignedDuration::from_hours(13);
    sim.run_fed(end, SignedDuration::from_hours(1), |sim| {
        while sim.planner.depth(Priority::Job) < 6 {
            sim.submit(Work {
                pacing: human(),
                active_hours: ActiveHoursMode::Prefer,
                ..work("example.org")
            });
        }
    });
    sim
}

#[test]
fn a_day_on_one_domain_is_visits_of_a_few_personas_at_a_time() {
    let sim = a_day_on_one_domain();
    let start = "2026-07-14T07:00:00Z".parse::<Timestamp>().unwrap();
    assert!(sim.log.len() > 1500, "{}", sim.log.len());

    // The domain's limits: three in flight, twenty a minute.
    let mut events: Vec<(Timestamp, i32)> = Vec::new();
    for (at, dispatch) in &sim.log {
        events.push((*at, 1));
        events.push((*at + browsing(dispatch), -1));
    }
    events.sort();
    let mut in_flight = 0;
    for (_, change) in events {
        in_flight += change;
        assert!(in_flight <= 3);
    }
    for (index, (at, _)) in sim.log.iter().enumerate() {
        let in_minute = sim.log[index..]
            .iter()
            .take_while(|(later, _)| *later - *at < SignedDuration::from_mins(1))
            .count();
        assert!(in_minute <= 20);
    }

    // Few addresses at a time, and over the day most of the pool.
    let mut windows: BTreeMap<i64, BTreeSet<PersonaId>> = BTreeMap::new();
    for (at, dispatch) in &sim.log {
        windows
            .entry((*at - start).as_mins() / 10)
            .or_default()
            .insert(dispatch.persona);
    }
    #[allow(clippy::cast_precision_loss)]
    let active = windows.values().map(BTreeSet::len).sum::<usize>() as f64 / windows.len() as f64;
    assert!(active < 5.5, "{active} addresses per ten minutes");
    assert!(windows.values().all(|personas| personas.len() <= 8));
    let everyone: BTreeSet<PersonaId> = sim.log.iter().map(|(_, d)| d.persona).collect();
    assert!(everyone.len() >= 15, "{}", everyone.len());

    // Visits: bursts with breaks, ended by the long break.
    let mut visit_pages = Vec::new();
    let mut visit_bursts = Vec::new();
    for persona in &everyone {
        let own = sim.starts_of(*persona);
        // Every page waits for the slot the one before left it, and the
        // persona stays under its cap.
        assert!(own.len() <= 300);
        let (mut pages, mut bursts) = (0_u32, 0_u32);
        for (index, (at, dispatch)) in own.iter().enumerate() {
            if dispatch.starts_visit {
                assert_eq!(dispatch.page_of_visit, 1);
                (pages, bursts) = (0, 0);
            }
            pages += 1;
            assert_eq!(dispatch.page_of_visit, pages);
            if dispatch.ends_burst {
                bursts += 1;
            }
            if let Some((next_at, next)) = own.get(index + 1) {
                assert!(*next_at >= dispatch.next_slot);
                if dispatch.ends_visit {
                    // Away for the long break: more than five minutes even
                    // at the short end, and the next page starts a visit.
                    assert!(*next_at - *at > SignedDuration::from_mins(5));
                    assert!(next.starts_visit);
                } else if dispatch.ends_burst {
                    assert!(*next_at - *at > secs(8));
                }
            }
            if dispatch.ends_visit {
                assert!(dispatch.ends_burst);
                visit_pages.push(i64::from(pages));
                visit_bursts.push(bursts);
            }
        }
    }
    assert!(visit_pages.len() > 40, "{} visits", visit_pages.len());
    visit_pages.sort_unstable();
    let median = percentile(&visit_pages, 0.5);
    assert!((14..=42).contains(&median), "{median} pages per visit");
    assert!(*visit_pages.last().unwrap() <= 70);
    // A visit that ran its course has two to five bursts; one that sat
    // idle for ten minutes may have ended early, never late.
    assert!(visit_bursts.iter().all(|bursts| (1..=5).contains(bursts)));
    assert!(visit_bursts.iter().filter(|bursts| **bursts >= 2).count() > visit_bursts.len() / 2);
}

#[test]
fn daily_caps_are_kept_in_each_personas_own_zone() {
    let mut tokyo = persona(0);
    tokyo.timezone = "Asia/Tokyo".to_owned();
    let mut honolulu = persona(2);
    honolulu.timezone = "Pacific/Honolulu".to_owned();
    let views = vec![tokyo, persona(1), honolulu];
    let mut sim = Sim::new(views.clone());
    sim.takes = Box::new(|_| millis(500));
    let capped = PacingProfile {
        daily_cap_per_persona_per_domain: 25,
        domain_concurrency: 3,
        ..brisk()
    };
    // From 12:00 UTC for two days: 21:00 in Tokyo, 14:00 in Berlin, 02:00
    // in Honolulu.
    sim.now = "2026-07-14T12:00:00Z".parse::<Timestamp>().unwrap();
    let begin = sim.now;
    sim.run_fed(
        begin + SignedDuration::from_hours(48),
        SignedDuration::from_hours(1),
        |sim| {
            while sim.planner.depth(Priority::Job) < 4 {
                sim.submit(Work {
                    pacing: capped,
                    ..work("example.org")
                });
            }
        },
    );

    for view in &views {
        let mut per_day: BTreeMap<civil::Date, Vec<Timestamp>> = BTreeMap::new();
        for (at, _) in sim.starts_of(view.id) {
            per_day
                .entry(place::local_day(*at, &view.timezone))
                .or_default()
                .push(*at);
        }
        // Three local days are touched by the two days, and on each the
        // persona fetched exactly its cap: never more, and with work
        // always waiting never less.
        assert_eq!(per_day.len(), 3, "{}", view.timezone);
        for (day, starts) in &per_day {
            assert_eq!(starts.len(), 25, "{} on {day}", view.timezone);
        }
        // A new day's first page leaves at the persona's own midnight.
        for (day, starts) in per_day.iter().skip(1) {
            let midnight =
                place::instant_of(day.to_datetime(civil::Time::midnight()), &view.timezone);
            assert!(
                starts[0] >= midnight && starts[0] - midnight < secs(40),
                "{} on {day}: {}",
                view.timezone,
                starts[0] - midnight
            );
        }
    }
    // The three midnights are hours apart: 15:00, 22:00 and 10:00 UTC.
    let midnights: BTreeSet<i8> = views
        .iter()
        .map(|view| {
            place::local_time(place::next_local_midnight(begin, &view.timezone), "UTC").hour()
        })
        .collect();
    assert_eq!(midnights, BTreeSet::from([15, 22, 10]));
}

#[test]
fn the_breaker_opens_on_blocks_and_closes_on_a_trial_that_succeeds() {
    let mut sim = Sim::new(personas(12));
    sim.takes = Box::new(|_| secs(5));
    // The site blocks everyone for fifty minutes, then answers again.
    let friendly_from = noon() + SignedDuration::from_mins(50);
    sim.ends = Box::new(move |_, at| {
        if at < friendly_from {
            Outcome::Forbidden
        } else {
            Outcome::Ok
        }
    });
    // A request every twenty seconds for three hours.
    sim.run(noon() + SignedDuration::from_hours(3), secs(20), |sim| {
        sim.submit(sync("example.org"));
    });

    // Five blocks, each on another persona, opened it.
    let blocks: Vec<&(Timestamp, Dispatch, Outcome)> = sim
        .ended
        .iter()
        .filter(|(_, _, outcome)| *outcome == Outcome::Forbidden)
        .collect();
    assert_eq!(blocks.len(), 6);
    let opened = blocks[4].0;
    assert!(opened < noon() + SignedDuration::from_mins(3));
    let burned: BTreeSet<PersonaId> = blocks[..5].iter().map(|(_, d, _)| d.persona).collect();
    assert_eq!(burned.len(), 5);
    assert!(blocks[..5].iter().all(|(_, dispatch, _)| !dispatch.trial));

    // While it was open nothing left: every request was answered at once
    // with the time the pause ends.
    let first_pause = opened + SignedDuration::from_mins(30);
    let during: Vec<&Refused> = sim
        .refused
        .iter()
        .filter(|(at, ..)| *at > opened && *at < first_pause)
        .collect();
    assert!(during.len() > 80, "{}", during.len());
    assert!(during.iter().all(
        |(_, _, reason, retry)| *reason == Refusal::DomainPaused && *retry == Some(first_pause)
    ));
    assert!(
        !sim.log
            .iter()
            .any(|(at, _)| *at > opened && *at < first_pause)
    );

    // After the pause one trial went, was blocked, and the pause doubled.
    let trial = blocks[5];
    assert!(trial.1.trial);
    assert!(!burned.contains(&trial.1.persona));
    let trial_left = sim
        .log
        .iter()
        .find(|(_, dispatch)| dispatch.grant == trial.1.grant)
        .unwrap()
        .0;
    assert!(trial_left >= first_pause && trial_left - first_pause < secs(20));
    let second_pause = trial.0 + SignedDuration::from_hours(1);
    assert!(
        !sim.log
            .iter()
            .any(|(at, _)| *at > trial_left && *at < second_pause)
    );

    // The second trial found the site friendly: closed, and work flows.
    let after: Vec<&(Timestamp, Dispatch)> = sim
        .log
        .iter()
        .filter(|(at, _)| *at >= second_pause)
        .collect();
    assert!(after[0].1.trial);
    assert!(after[0].0 - second_pause < secs(20));
    assert!(after.len() > 100, "{}", after.len());
    assert!(after[1..].iter().all(|(_, dispatch)| !dispatch.trial));
    let breaker = sim.facts["example.org"].breaker.clone().unwrap();
    assert_eq!(breaker.state, BreakerState::Closed);
    assert_eq!((breaker.trips, breaker.block_count_1h), (0, 0));
    assert!(
        !sim.refused
            .iter()
            .any(|(at, ..)| *at > after[0].0 + secs(5))
    );
    // Only six personas ever met the block.
    assert_eq!(
        sim.facts["example.org"]
            .states
            .values()
            .filter(|state| state.cooldown_until.is_some())
            .count(),
        6
    );
}

/// Twenty personas on a mixed load for three hours: jobs always waiting on
/// five domains, and every ten minutes twenty synchronous requests for
/// twenty other domains in the same instant.
fn a_mixed_afternoon() -> Sim {
    let mut sim = Sim::new(personas(20));
    sim.takes = Box::new(browsing);
    let begin = sim.now;
    let mut volleys = 0_i64;
    sim.run_fed(
        begin + SignedDuration::from_hours(3),
        SignedDuration::from_mins(10),
        |sim| {
            for site in 0..5 {
                let domain = format!("shop{site}.test");
                if !sim.planner.domains_waiting().contains(&domain) {
                    sim.submit(Work {
                        pacing: human(),
                        ..work(&domain)
                    });
                }
            }
            if sim.now - begin >= SignedDuration::from_mins(volleys * 10) {
                volleys += 1;
                for site in 0..20 {
                    sim.submit(Work {
                        pacing: human(),
                        ..sync(&format!("news{site}.test"))
                    });
                }
            }
        },
    );
    sim
}

#[test]
fn twenty_personas_never_dispatch_in_lockstep() {
    let sim = a_mixed_afternoon();
    assert!(sim.log.len() > 1200, "{}", sim.log.len());
    let everyone: BTreeSet<PersonaId> = sim.log.iter().map(|(_, d)| d.persona).collect();
    assert_eq!(everyone.len(), 20);

    // 1. No two personas share a sequence of waits: each paces itself from
    //    its own seed at its own factor.
    let mut sequences: BTreeSet<Vec<i64>> = BTreeSet::new();
    let mut seeds = BTreeSet::new();
    for persona in &everyone {
        let waits: Vec<i64> = sim
            .starts_of(*persona)
            .iter()
            .take(6)
            .map(|(at, dispatch)| in_millis(dispatch.next_slot - *at))
            .collect();
        assert_eq!(waits.len(), 6);
        assert!(sequences.insert(waits));
        for (_, dispatch) in sim.starts_of(*persona) {
            seeds.insert((dispatch.domain.clone(), dispatch.pacing_seed.to_string()));
        }
    }
    let streams = seeds.len();
    let by_seed: BTreeSet<&String> = seeds.iter().map(|(_, seed)| seed).collect();
    assert_eq!(by_seed.len(), streams);
    let factors: BTreeSet<u64> = sim
        .views
        .values()
        .map(|view| pacing_factor(&view.seed).to_bits())
        .collect();
    assert_eq!(factors.len(), 20);

    // 2. No shared timer. Nearly every start is timed by its persona's own
    //    slot (the end of its page before, plus its own rest), drawn from
    //    its own seed in whole milliseconds, so two personas share a
    //    millisecond only by chance: about once in a thousand starts, never
    //    three of them, and never the same two again. And starts are not
    //    gathered on any tick of the simulation (the work arrived on whole
    //    seconds).
    let mut starts: Vec<(Timestamp, PersonaId)> =
        sim.log.iter().map(|(at, d)| (*at, d.persona)).collect();
    starts.sort();
    let together: Vec<_> = starts
        .windows(2)
        .filter(|pair| pair[0].1 != pair[1].1 && pair[0].0 == pair[1].0)
        .collect();
    assert!(together.len() <= 2, "{together:?}");
    assert!(
        starts.windows(3).all(|three| three[0].0 != three[2].0),
        "three starts in one millisecond"
    );
    let pairs: BTreeSet<(PersonaId, PersonaId)> = together
        .iter()
        .map(|pair| (pair[0].1.min(pair[1].1), pair[0].1.max(pair[1].1)))
        .collect();
    assert_eq!(pairs.len(), together.len());
    let on_the_second = starts
        .iter()
        .filter(|(at, _)| at.subsec_millisecond() == 0)
        .count();
    assert!(on_the_second * 10 < starts.len(), "{on_the_second}");

    // 3. Starts of different personas within a quarter of a second of each
    //    other are no more frequent than for independent arrivals at the
    //    same rate, and never closer than the shortest drawn pause unless
    //    one of them was timed by its persona's own slot.
    let close = starts
        .windows(2)
        .filter(|pair| pair[0].1 != pair[1].1 && pair[1].0 - pair[0].0 < millis(250))
        .count();
    #[allow(clippy::cast_precision_loss)]
    let (count, span) = (
        starts.len() as f64,
        (starts[starts.len() - 1].0 - starts[0].0).as_secs_f64(),
    );
    let independent = count * (1.0 - (-(count / span) * 0.25).exp());
    #[allow(clippy::cast_precision_loss)]
    let close = close as f64;
    assert!(close <= independent, "{close} against {independent}");

    // The volleys: twenty requests in one instant leave over many seconds.
    let begin = noon();
    for volley in 0..18 {
        let arrived = begin + SignedDuration::from_mins(volley * 10);
        let mut left: Vec<Timestamp> = sim
            .log
            .iter()
            .filter(|(at, dispatch)| {
                dispatch.domain.starts_with("news") && *at - dispatch.waited == arrived
            })
            .map(|(at, _)| *at)
            .collect();
        left.sort();
        assert_eq!(left.len(), 20, "volley {volley}");
        let in_first_100ms = left
            .iter()
            .filter(|at| **at - arrived < millis(100))
            .count();
        assert!(in_first_100ms <= 1, "volley {volley}: {in_first_100ms}");
        assert!(left[19] - left[0] > secs(5), "volley {volley}");
        for pair in left.windows(2) {
            assert!(pair[1] - pair[0] >= millis(120), "volley {volley}");
        }
    }
}

#[test]
fn the_same_seed_replays_the_same_afternoon() {
    let (first, second) = (a_mixed_afternoon(), a_mixed_afternoon());

    assert_eq!(first.log.len(), second.log.len());
    assert!(
        first
            .log
            .iter()
            .zip(&second.log)
            .all(|(a, b)| a.0 == b.0 && a.1.persona == b.1.persona && a.1.domain == b.1.domain)
    );
}

#[test]
fn the_managers_own_work_leaves_the_last_session_to_work_that_waits() {
    let done = Completion {
        courtesy: Courtesy::NotTheSite,
        blocked: false,
        proxy_failed: false,
    };
    let waiting_for = |persona: u128| Work {
        pin: Some(id(persona)),
        ..sync("shop.test")
    };

    // Two sessions in all, three per engine: only the first limit binds.
    let mut limits = rules();
    limits.max_browser_sessions = 2;
    limits.max_per_engine = 3;
    let mut planner = Planner::new(limits, Seed::from_u64(3));
    planner.set_personas(personas(6));
    // Nothing waits: both sessions can be had, each under its own name.
    let first = planner.reserve(id(0), true).unwrap();
    let second = planner.reserve(id(1), true).unwrap();
    assert_ne!(first, second);
    assert_eq!(planner.in_flight(Render::Browser), 2);
    assert_eq!(planner.reserve(id(2), true), Err(Held::NoSlot));
    assert!(planner.complete(second, noon(), done));
    assert_eq!(planner.in_flight(Render::Browser), 1);
    // A request for a browser waits (its persona is taken): the one free
    // session is kept for it, whatever the engine of who asks.
    let ticket = planner.submit(waiting_for(0), noon());
    assert_eq!(planner.plan(noon(), &HashMap::new()), []);
    assert_eq!(planner.reserve(id(1), true), Err(Held::NoSlot));
    assert_eq!(planner.reserve(id(2), true), Err(Held::NoSlot));
    // An operator's self-test counts as a synchronous request: it takes
    // the free session, and then there is none for anybody.
    let asked = planner.reserve_for_operator(id(1)).unwrap();
    assert_eq!(planner.in_flight(Render::Browser), 2);
    assert_eq!(planner.reserve_for_operator(id(2)), Err(Held::NoSlot));
    assert_eq!(planner.reserve_for_operator(id(1)), Err(Held::PersonaBusy));
    assert_eq!(
        planner.reserve_for_operator(id(99)),
        Err(Held::UnknownPersona)
    );
    assert!(planner.complete(asked, noon(), done));
    // Nobody waits any more: it can be had again.
    planner.cancel(ticket);
    let again = planner.reserve(id(1), true).unwrap();
    assert_ne!(again, first);
    assert!(planner.complete(again, noon(), done));
    // Work for the http path wants no browser session.
    let mut plain = waiting_for(0);
    plain.render = Render::Http;
    planner.submit(plain, noon());
    planner.reserve(id(1), true).unwrap();
    assert_eq!(planner.in_flight(Render::Browser), 2);

    // Six sessions in all, two per engine: only the second limit binds.
    let mut limits = rules();
    limits.max_browser_sessions = 6;
    limits.max_per_engine = 2;
    let mut planner = Planner::new(limits, Seed::from_u64(3));
    planner.set_personas(personas(6));
    planner.reserve(id(0), true).unwrap();
    planner.submit(waiting_for(0), noon());
    assert_eq!(planner.plan(noon(), &HashMap::new()), []);
    // The engine of the taken persona keeps its last session; the other
    // engine keeps one of its two.
    assert_eq!(planner.reserve(id(2), true), Err(Held::NoSlot));
    planner.reserve(id(1), true).unwrap();
    assert_eq!(planner.reserve(id(3), true), Err(Held::NoSlot));
    assert_eq!(planner.in_flight(Render::Browser), 2);
    // An operator's self-test takes the engine's last session, and no
    // stop holds it.
    planner.set_stop(Some(Refusal::BandwidthExhausted));
    assert_eq!(
        planner.reserve(id(4), true),
        Err(Held::Stopped(Refusal::BandwidthExhausted))
    );
    planner.reserve_for_operator(id(2)).unwrap();
    assert_eq!(planner.reserve_for_operator(id(4)), Err(Held::NoSlot));
    assert_eq!(planner.in_flight(Render::Browser), 3);
}

#[test]
fn work_that_would_rather_be_refused_is_told_when_to_come_back() {
    let mut planner = Planner::new(rules(), Seed::from_u64(3));
    planner.set_personas(personas(1));
    let back_at = noon() + SignedDuration::from_hours(2);
    let mut state = PersonaDomainState::new(id(0), "shop.test");
    state.cooldown_until = Some(back_at);
    let facts = HashMap::from([(
        "shop.test".to_owned(),
        DomainFacts {
            states: HashMap::from([(id(0), state)]),
            breaker: None,
        },
    )]);
    let with_patience = |until: Option<Timestamp>| Work {
        give_up_at: until,
        ..sync("shop.test")
    };

    // The only persona is back in two hours. Without a limit the work
    // waits for it, and so it does with a limit at or after that moment.
    planner.submit(with_patience(None), noon());
    planner.submit(with_patience(Some(back_at)), noon());
    planner.submit(with_patience(Some(back_at + secs(1))), noon());
    assert_eq!(planner.plan(noon(), &facts), []);
    assert_eq!(planner.wake_at(), Some(back_at));
    assert_eq!(planner.depth(Priority::Sync), 3);

    // With a limit before it, the work is refused at once and told when.
    let hurried = planner.submit(with_patience(Some(back_at - secs(1))), noon());
    assert_eq!(
        planner.plan(noon(), &facts),
        [Decision::Refuse {
            work: hurried,
            reason: Refusal::NoPersona,
            retry_at: Some(back_at),
        }]
    );
    assert_eq!(planner.depth(Priority::Sync), 3);
}

/// F285: what a synchronous fetch is told while its two personas are kept
/// from the site as `keep` says.
fn told(
    views: Vec<PersonaView>,
    now: Timestamp,
    work: Work,
    mut keep: impl FnMut(&mut PersonaDomainState),
) -> Option<Timestamp> {
    let mut sim = Sim::new(views);
    sim.now = now;
    for number in 0..2 {
        keep(sim.state(id(number), "shop.test"));
    }
    sim.submit(work);
    match sim.planner.plan(now, &sim.facts).as_slice() {
        [] => None,
        [
            Decision::Refuse {
                reason: Refusal::NoPersona,
                retry_at,
                ..
            },
        ] => Some(retry_at.unwrap()),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_caller_is_told_at_once_when_nobody_may_read_before_its_wait_ends() {
    let now = noon();
    let wall = now + secs(180);
    let waits = || Work {
        wall_ends: Some(wall),
        ..sync("shop.test")
    };
    // Both cool: the first of them decides, to the moment.
    let cooling = |first: Timestamp, work: Work| {
        told(personas(2), now, work, |state| {
            let later = SignedDuration::from_hours(if state.persona_id == id(0) { 0 } else { 5 });
            state.cooldown_until = Some(first + later);
        })
    };
    let after = wall + millis(1);
    assert_eq!(cooling(after, waits()), Some(after));
    assert_eq!(cooling(wall, waits()), None);
    assert_eq!(cooling(wall - millis(1), waits()), None);
    // Nobody waits for a job's page, and a scout's request is no caller's.
    assert_eq!(cooling(after, sync("shop.test")), None);
    assert_eq!(cooling(after, work("shop.test")), None);

    // Both have read their day: the first of them reads after midnight.
    let capped = |state: &mut PersonaDomainState| {
        state.requests_today = brisk().daily_cap_per_persona_per_domain;
        state.counter_day = Some(place::local_day(now, "Europe/Berlin"));
    };
    let midnight = place::next_local_midnight(now, "Europe/Berlin");
    assert_eq!(told(personas(2), now, waits(), capped), Some(midnight));
    // Just before midnight it waits.
    let late = midnight - secs(60);
    let until = Work {
        wall_ends: Some(late + secs(180)),
        ..sync("shop.test")
    };
    assert_eq!(told(personas(2), late, until, capped), None);

    // One that may read keeps the fetch waiting, though it cannot now: here
    // for the domain's one place.
    let one_free = |state: &mut PersonaDomainState| {
        if state.persona_id == id(0) {
            state.cooldown_until = Some(after);
        }
    };
    let mut busy = Sim::new(personas(2));
    busy.takes = Box::new(|_| SignedDuration::from_mins(10));
    busy.submit(Work {
        pin: Some(id(1)),
        ..sync("shop.test")
    });
    busy.settle();
    one_free(busy.state(id(0), "shop.test"));
    busy.submit(waits());
    busy.settle();
    assert_eq!(busy.refused, []);

    // A session has its one persona.
    let pinned = |persona| Work {
        pin: Some(id(persona)),
        ..waits()
    };
    let mut sim = Sim::new(personas(2));
    one_free(sim.state(id(0), "shop.test"));
    let ticket = sim.submit(pinned(0));
    sim.settle();
    assert_eq!(
        sim.refused,
        [(now, ticket, Refusal::NoPersona, Some(after))]
    );
}

#[test]
fn a_caller_waits_out_everything_but_a_cooling_and_the_daily_cap() {
    // 03:00 in Berlin, where the personas sleep until the morning.
    let night = "2026-07-14T01:00:00Z".parse::<Timestamp>().unwrap();
    let wall = night + secs(180);
    let waits = Work {
        wall_ends: Some(wall),
        active_hours: ActiveHoursMode::Enforce,
        ..sync("shop.test")
    };
    assert_eq!(told(personas(2), night, waits.clone(), |_| ()), None);
    // A cooling that ends within the wait, and then the night.
    let short = |state: &mut PersonaDomainState| {
        state.cooldown_until = Some(night + secs(10));
    };
    assert_eq!(told(personas(2), night, waits.clone(), short), None);
    // One that outlasts it: the moment is that of the morning after it.
    let long = |state: &mut PersonaDomainState| {
        state.cooldown_until = Some(wall + secs(1));
    };
    let morning = personas(2)
        .iter()
        .map(|view| day::next_up(&view.seed, night, &view.timezone, &day_rules()))
        .min();
    assert_eq!(told(personas(2), night, waits.clone(), long), morning);

    // The day they have read ends in the night: they read in the morning.
    let day = noon();
    let waits = Work {
        wall_ends: Some(day + secs(180)),
        ..waits
    };
    let capped = |state: &mut PersonaDomainState| {
        state.requests_today = brisk().daily_cap_per_persona_per_domain;
        state.counter_day = Some(place::local_day(day, "Europe/Berlin"));
    };
    let midnight = place::next_local_midnight(day, "Europe/Berlin");
    let morning = personas(2)
        .iter()
        .map(|view| day::next_up(&view.seed, midnight, &view.timezone, &day_rules()))
        .min();
    assert!(morning > Some(midnight));
    assert_eq!(told(personas(2), day, waits, capped), morning);
}

#[test]
fn a_persona_whose_proxy_is_known_to_come_back_is_waited_for() {
    let now = noon();
    let wall = now + secs(180);
    let back = |ready_at, own: Option<Timestamp>| {
        let mut views = personas(2);
        views[1].ready = false;
        views[1].ready_at = ready_at;
        let work = Work {
            wall_ends: Some(wall),
            ..sync("shop.test")
        };
        told(views, now, work, |state| {
            state.cooldown_until = if state.persona_id == id(0) {
                Some(now + SignedDuration::from_hours(5))
            } else {
                own
            };
        })
    };
    let hours = |count| Some(now + SignedDuration::from_hours(count));
    // Within the wait, unless it cools as well.
    assert_eq!(back(Some(now + secs(60)), None), None);
    assert_eq!(back(Some(now + secs(60)), hours(2)), hours(2));
    // After it: the first of the two is told.
    assert_eq!(back(hours(3), None), hours(3));
    assert_eq!(back(hours(6), None), hours(5));
    // Nobody knows when: it may be back in time, unless it cools as well.
    assert_eq!(back(None, None), None);
    assert_eq!(back(None, hours(2)), hours(2));
}

#[test]
fn what_else_refuses_a_caller_goes_before_the_end_of_its_wait() {
    let now = noon();
    let waits = Work {
        wall_ends: Some(now + secs(180)),
        ..sync("shop.test")
    };
    let mut sim = Sim::new(personas(1));
    sim.state(id(0), "shop.test").cooldown_until = Some(now + SignedDuration::from_hours(2));
    let mut breaker = DomainBreaker::closed("shop.test", now);
    for _ in 0..sim.breaker.threshold {
        breaker.record_block(now, &sim.breaker);
    }
    let paused_until = breaker.paused_until;
    sim.facts.get_mut("shop.test").unwrap().breaker = Some(breaker);
    let ticket = sim.submit(waits);
    sim.settle();
    assert_eq!(
        sim.refused,
        [(now, ticket, Refusal::DomainPaused, paused_until)]
    );
}

// --- A job's visitors (spec §16.6, milestone M9) -------------------------

/// A batch of `total` pages of one domain, worked the way the job worker
/// works one: at most `max` of its pages wait in the scheduler at a time,
/// and each names the personas that read the domain for the batch so far
/// (the last `max` that got a page through).
fn run_batch(sim: &mut Sim, domain: &str, total: usize, max: u32, until: Timestamp) {
    let mut submitted = 0_usize;
    sim.run_fed(until, SignedDuration::from_mins(10), |sim| {
        let mut known: Vec<PersonaId> = Vec::new();
        for (_, dispatch, outcome) in &sim.ended {
            known.retain(|persona| *persona != dispatch.persona);
            if dispatch.domain == domain && outcome.is_success() {
                known.push(dispatch.persona);
            }
        }
        let keep = usize::try_from(max).unwrap();
        if known.len() > keep {
            known.drain(..known.len() - keep);
        }
        let waiting = sim
            .log
            .len()
            .saturating_sub(sim.ended.len())
            .saturating_add(sim.planner.depth(Priority::Job));
        if submitted < total && waiting < keep {
            sim.submit(Work {
                pacing: human(),
                active_hours: ActiveHoursMode::Prefer,
                visitors: Some(Visitors { known, max }),
                ..work(domain)
            });
            submitted += 1;
        }
    });
}

#[test]
fn a_batch_of_fifty_pages_of_one_site_is_one_visitor_reading_in_sittings() {
    let mut sim = Sim::new(personas(20));
    sim.takes = Box::new(browsing);
    let start = noon();

    run_batch(
        &mut sim,
        "example.org",
        50,
        1,
        start + SignedDuration::from_hours(24),
    );

    // Every page was read, by one address, one at a time.
    assert_eq!(sim.ended.len(), 50);
    let readers: BTreeSet<PersonaId> = sim.log.iter().map(|(_, d)| d.persona).collect();
    assert_eq!(readers.len(), 1);
    for pair in sim.log.windows(2) {
        assert!(pair[1].0 >= pair[0].0 + browsing(&pair[0].1));
        // Each page waits for the slot the one before left it.
        assert!(pair[1].0 >= pair[0].1.next_slot);
    }
    // In sittings: more than one visit, each ended by the long break, and
    // the batch waited that break out instead of sending another address.
    let visits = sim.log.iter().filter(|(_, d)| d.starts_visit).count();
    assert!((2..=6).contains(&visits), "{visits} visits");
    let longest = sim
        .log
        .windows(2)
        .map(|pair| pair[1].0 - pair[0].0)
        .max()
        .unwrap();
    assert!(longest > SignedDuration::from_mins(5), "{longest}");
    // An hour or two, not ten minutes and not a day.
    let took = sim.ended.last().unwrap().0 - start;
    assert!(
        took > SignedDuration::from_mins(25) && took < SignedDuration::from_hours(8),
        "{took}"
    );
}

#[test]
fn without_visitors_the_same_batch_is_dealt_out_to_several_addresses() {
    // The planner as it was: what the visitors rule is there to prevent.
    let mut sim = Sim::new(personas(20));
    sim.takes = Box::new(browsing);
    let mut submitted = 0;
    sim.run_fed(
        noon() + SignedDuration::from_hours(24),
        SignedDuration::from_mins(10),
        |sim| {
            let waiting = sim.log.len() - sim.ended.len() + sim.planner.depth(Priority::Job);
            if submitted < 50 && waiting < 1 {
                sim.submit(Work {
                    pacing: human(),
                    active_hours: ActiveHoursMode::Prefer,
                    ..work("example.org")
                });
                submitted += 1;
            }
        },
    );

    assert_eq!(sim.ended.len(), 50);
    let readers: BTreeSet<PersonaId> = sim.log.iter().map(|(_, d)| d.persona).collect();
    assert!(readers.len() >= 2, "{}", readers.len());
}

#[test]
fn a_batch_that_may_have_three_visitors_has_three_and_no_more() {
    let mut sim = Sim::new(personas(20));
    sim.takes = Box::new(browsing);
    let start = noon();

    run_batch(
        &mut sim,
        "example.org",
        90,
        3,
        start + SignedDuration::from_hours(24),
    );

    assert_eq!(sim.ended.len(), 90);
    let mut pages: BTreeMap<PersonaId, usize> = BTreeMap::new();
    for (_, dispatch) in &sim.log {
        *pages.entry(dispatch.persona).or_default() += 1;
    }
    // Three addresses share the list; a fourth may have read a page or two
    // while the batch was still finding out who its visitors were.
    let regulars = pages.values().filter(|count| **count >= 5).count();
    assert_eq!(regulars, 3, "{pages:?}");
    assert!(pages.len() <= 4, "{pages:?}");
    // And it is quicker than one visitor would be.
    let took = sim.ended.last().unwrap().0 - start;
    assert!(took < SignedDuration::from_hours(3), "{took}");
}

#[test]
fn a_batch_takes_another_visitor_only_when_its_own_cannot_go_on() {
    let mut sim = Sim::new(personas(20));
    sim.takes = Box::new(browsing);
    // The site turns the batch's first visitor away at its twelfth page.
    let mut seen = 0;
    sim.ends = Box::new(move |_, _| {
        seen += 1;
        if seen == 12 {
            Outcome::Forbidden
        } else {
            Outcome::Ok
        }
    });
    let start = noon();

    run_batch(
        &mut sim,
        "example.org",
        40,
        1,
        start + SignedDuration::from_hours(24),
    );

    // The blocked page was not retried here (the pipeline does that), so
    // 39 pages were read and one was refused.
    assert_eq!(sim.ended.len(), 40);
    let first = sim.log[0].1.persona;
    let blocked_at = sim.ended[11].0;
    assert_eq!(sim.ended[11].1.persona, first);
    assert!(sim.log[..12].iter().all(|(_, d)| d.persona == first));
    // From then on another address reads, the same one to the end: the
    // first is cooling for a day and is not waited for.
    let second = sim.log[12].1.persona;
    assert_ne!(second, first);
    assert!(sim.log[12..].iter().all(|(_, d)| d.persona == second));
    assert!(sim.log[12].1.starts_visit);
    assert!(sim.log[12].0 - blocked_at < SignedDuration::from_mins(5));
}

#[test]
fn a_visitor_at_its_daily_cap_is_replaced_and_a_sleeping_one_is_waited_for() {
    // A cap of ten pages a day: the batch's visitor reads ten, another
    // takes over, and nobody reads more than ten.
    let mut sim = Sim::new(personas(20));
    sim.takes = Box::new(|_| secs(20));
    let capped = PacingProfile {
        daily_cap_per_persona_per_domain: 10,
        ..brisk()
    };
    let mut submitted = 0;
    sim.run_fed(
        noon() + SignedDuration::from_hours(6),
        SignedDuration::from_mins(10),
        |sim| {
            let mut known: Vec<PersonaId> = Vec::new();
            for (_, dispatch, _) in &sim.ended {
                known.retain(|persona| *persona != dispatch.persona);
                known.push(dispatch.persona);
            }
            if known.len() > 1 {
                known.drain(..known.len() - 1);
            }
            let waiting = sim.log.len() - sim.ended.len() + sim.planner.depth(Priority::Job);
            if submitted < 25 && waiting < 1 {
                sim.submit(Work {
                    pacing: capped,
                    visitors: Some(Visitors { known, max: 1 }),
                    ..work("example.org")
                });
                submitted += 1;
            }
        },
    );
    assert_eq!(sim.ended.len(), 25);
    let order: Vec<PersonaId> = sim.log.iter().map(|(_, d)| d.persona).collect();
    assert!(order[..10].iter().all(|persona| *persona == order[0]));
    assert!(order[10..20].iter().all(|persona| *persona == order[10]));
    assert!(order[20..].iter().all(|persona| *persona == order[20]));
    assert_eq!(
        [order[0], order[10], order[20]]
            .into_iter()
            .collect::<BTreeSet<_>>()
            .len(),
        3
    );

    // A batch that meets the night waits for its own visitor's morning.
    let mut sim = Sim::new(personas(20));
    sim.takes = Box::new(browsing);
    // 21:30 in Berlin, and four hours of reading: longer than anybody
    // stays up.
    sim.now = "2026-07-14T19:30:00Z".parse::<Timestamp>().unwrap();
    let evening = sim.now;
    run_batch(
        &mut sim,
        "example.org",
        160,
        1,
        evening + SignedDuration::from_hours(40),
    );
    assert_eq!(sim.ended.len(), 160);
    let readers: BTreeSet<PersonaId> = sim.log.iter().map(|(_, d)| d.persona).collect();
    assert_eq!(readers.len(), 1);
    // Nothing between its bedtime and its getting up.
    let night = sim
        .log
        .windows(2)
        .map(|pair| pair[1].0 - pair[0].0)
        .max()
        .unwrap();
    assert!(night > SignedDuration::from_hours(5), "{night}");
    assert!(sim.log.iter().all(|(_, d)| !d.woken));
}

#[test]
fn work_that_would_rather_be_refused_is_told_when_its_visitor_is_back() {
    // The job worker does not hold a page in the scheduler for an hour: it
    // asks to be refused past a few minutes, and is told when to come back.
    let mut sim = Sim::new(personas(5));
    sim.takes = Box::new(|_| secs(15));
    run_batch(
        &mut sim,
        "example.org",
        3,
        1,
        noon() + SignedDuration::from_mins(30),
    );
    let visitor = sim.log[0].1.persona;
    // Its visitor cools for another reason than this batch? No: it sleeps.
    // Put the clock at night and ask with a give-up time.
    sim.now = "2026-07-15T01:00:00Z".parse::<Timestamp>().unwrap();
    let ticket = sim.submit(Work {
        pacing: human(),
        active_hours: ActiveHoursMode::Prefer,
        visitors: Some(Visitors {
            known: vec![visitor],
            max: 1,
        }),
        give_up_at: Some(sim.now + SignedDuration::from_mins(5)),
        ..work("example.org")
    });
    sim.settle();

    let (_, refused, reason, retry_at) = sim.refused.last().copied().unwrap();
    assert_eq!((refused, reason), (ticket, Refusal::NoPersona));
    // In the morning, when its own visitor is up: not before five o'clock
    // and not after nine in Berlin.
    let back = retry_at.unwrap();
    assert!(back > sim.now + SignedDuration::from_hours(3), "{back}");
    assert!(back < sim.now + SignedDuration::from_hours(8), "{back}");
    // Nobody else was sent in its place.
    assert_eq!(sim.log.len(), 3);
}

// --- Follow-up F54: a batch does not stand still for one visitor -------

/// Persona 0 lives in Los Angeles, where it is three in the morning at
/// noon in Berlin; 1 and 2 are in Berlin, 3 and 4 are no visitors of the
/// batch.
fn a_night_owl_and_two_readers() -> Sim {
    let night_owl = PersonaView {
        timezone: "America/Los_Angeles".to_owned(),
        ..persona(0)
    };
    let mut sim = Sim::new(vec![
        night_owl,
        persona(1),
        persona(2),
        persona(3),
        persona(4),
    ]);
    sim.takes = Box::new(|_| secs(20));
    sim
}

/// A page of a batch whose visitors are personas 0, 1 and 2, as the job
/// worker asks for it: rather refused than waiting past five minutes.
fn a_page_of_the_batch(sim: &Sim, pacing: PacingProfile) -> Work {
    Work {
        pacing,
        active_hours: ActiveHoursMode::Prefer,
        visitors: Some(Visitors {
            known: vec![id(0), id(1), id(2)],
            max: 3,
        }),
        give_up_at: Some(sim.now + SignedDuration::from_mins(5)),
        ..work("example.org")
    }
}

/// Follow-up F54. Of a batch's three visitors one sleeps and two are in
/// the middle of a page. The next page waits for one of the two, who are
/// back at the end of their page and the rest after it. It used to be
/// refused with the sleeper's morning, and the job worker then left the
/// whole site alone until that morning.
#[test]
fn a_batch_waits_for_a_visitor_in_the_middle_of_a_page_rather_than_give_up_for_one_asleep() {
    let mut sim = a_night_owl_and_two_readers();
    for _ in 0..2 {
        let page = a_page_of_the_batch(&sim, brisk());
        sim.submit(page);
    }
    sim.run_until(noon() + secs(10));
    let reading: BTreeSet<PersonaId> = sim.log.iter().map(|(_, d)| d.persona).collect();
    assert_eq!(reading, BTreeSet::from([id(1), id(2)]));
    assert_eq!(sim.ended.len(), 0);

    let page = a_page_of_the_batch(&sim, brisk());
    let third = sim.submit(page);
    sim.run_until(noon() + SignedDuration::from_mins(2));

    assert!(sim.refused.is_empty(), "{:?}", sim.refused);
    let (at, dispatch) = sim.log.iter().find(|(_, d)| d.work == third).unwrap();
    assert!([id(1), id(2)].contains(&dispatch.persona));
    // As soon as the first of the two is done with its page.
    let first_back = sim.ended.first().unwrap().0;
    assert!(*at >= first_back && *at < first_back + secs(5), "{at}");
    assert_eq!(sim.log.len(), 3);
}

/// Follow-up F54. The same batch when neither reader may start another
/// page for ten minutes: the page is refused, and told to come back at the
/// first of their slots, not at the sleeper's morning.
#[test]
fn a_batch_that_would_rather_be_refused_comes_back_at_the_first_slot_of_its_readers() {
    let slow = PacingProfile {
        gap_ms: Distribution::Uniform(Uniform {
            min: 600_000.0,
            max: 600_000.0,
        }),
        ..brisk()
    };
    let mut sim = a_night_owl_and_two_readers();
    for _ in 0..2 {
        let page = a_page_of_the_batch(&sim, slow);
        sim.submit(page);
    }
    sim.run_until(noon() + secs(10));
    assert_eq!(sim.log.len(), 2);

    let page = a_page_of_the_batch(&sim, slow);
    let third = sim.submit(page);
    sim.settle();

    let (_, refused, reason, retry_at) = sim.refused.last().copied().unwrap();
    assert_eq!((refused, reason), (third, Refusal::NoPersona));
    assert_eq!(retry_at, Some(sim.log[0].0 + SignedDuration::from_mins(10)));
}

/// Follow-up F54. A batch whose one reader is awake: while it waits out
/// the gap before its next page, the page that has it waits for it, and
/// the page behind waits its turn after that one instead of being refused
/// with the sleeper's morning.
#[test]
fn a_page_of_a_batch_waits_its_turn_behind_another_for_the_same_visitor() {
    let half_a_minute = PacingProfile {
        gap_ms: Distribution::Uniform(Uniform {
            min: 30_000.0,
            max: 30_000.0,
        }),
        ..brisk()
    };
    let mut sim = a_night_owl_and_two_readers();
    sim.takes = Box::new(|_| secs(1));
    let ask = |sim: &mut Sim| {
        let page = Work {
            visitors: Some(Visitors {
                known: vec![id(0), id(1)],
                max: 2,
            }),
            ..a_page_of_the_batch(sim, half_a_minute)
        };
        sim.submit(page)
    };
    ask(&mut sim);
    sim.run_until(noon() + secs(5));
    assert_eq!(sim.log.len(), 1);
    assert_eq!(sim.ended.len(), 1);

    // Two pages wait: the first for the reader's slot, the second behind it.
    let second = ask(&mut sim);
    let third = ask(&mut sim);
    sim.run_until(noon() + SignedDuration::from_mins(2));

    assert!(sim.refused.is_empty(), "{:?}", sim.refused);
    let order: Vec<(Ticket, PersonaId)> =
        sim.log.iter().map(|(_, d)| (d.work, d.persona)).collect();
    assert_eq!(order[1..], [(second, id(1)), (third, id(1))]);
    assert_eq!(sim.log[1].0, noon() + secs(30));
    assert_eq!(sim.log[2].0, noon() + secs(60));
}

/// A batch of `total` pages of one domain worked the way the job worker
/// works one: at most `max` of its pages in the scheduler at a time, each
/// naming the batch's visitors so far and rather refused than waiting past
/// five minutes; a refused page is first in line again, and the site is
/// left alone until the time it was told or until a page of the site
/// ends, whichever comes first. Returns when the last page ended.
fn run_batch_as_the_worker_does(
    sim: &mut Sim,
    domain: &str,
    total: usize,
    max: u32,
    until: Timestamp,
) -> Timestamp {
    let keep = usize::try_from(max).unwrap();
    let mut submitted = 0_usize;
    let mut seen_refused = 0_usize;
    let mut seen_ended = 0_usize;
    let mut held: Option<Timestamp> = None;
    let mut give_up: HashMap<Ticket, Timestamp> = HashMap::new();
    loop {
        loop {
            let before = (sim.log.len(), sim.ended.len(), sim.refused.len(), submitted);
            while seen_refused < sim.refused.len() {
                let (at, ticket, _, retry_at) = sim.refused[seen_refused];
                seen_refused += 1;
                // Refused only when nobody it may have is reading a page
                // after which it could start in time.
                let limit = give_up[&ticket];
                let reading = sim
                    .flying
                    .iter()
                    .any(|(_, dispatch)| dispatch.next_slot <= limit);
                assert!(at > limit || !reading, "refused at {at}");
                submitted -= 1;
                let back = retry_at.unwrap_or(at + SignedDuration::from_mins(1));
                held = Some(held.map_or(back, |held| held.max(back)));
            }
            if seen_ended < sim.ended.len() {
                // What the refused page was told no longer holds.
                seen_ended = sim.ended.len();
                held = None;
            }
            let mut known: Vec<PersonaId> = Vec::new();
            for (_, dispatch, outcome) in &sim.ended {
                known.retain(|persona| *persona != dispatch.persona);
                if dispatch.domain == domain && outcome.is_success() {
                    known.push(dispatch.persona);
                }
            }
            if known.len() > keep {
                known.drain(..known.len() - keep);
            }
            let now = sim.now;
            while held.is_none_or(|held| held <= now)
                && submitted < total
                && sim.planner.depth(Priority::Job) + sim.flying.len() < keep
            {
                let ticket = sim.submit(Work {
                    pacing: human(),
                    active_hours: ActiveHoursMode::Prefer,
                    visitors: Some(Visitors {
                        known: known.clone(),
                        max,
                    }),
                    give_up_at: Some(now + SignedDuration::from_mins(5)),
                    ..work(domain)
                });
                give_up.insert(ticket, now + SignedDuration::from_mins(5));
                submitted += 1;
            }
            sim.settle();
            if (sim.log.len(), sim.ended.len(), sim.refused.len(), submitted) == before {
                break;
            }
        }
        let last = sim.ended.last().map(|(at, _, _)| *at);
        if sim.ended.len() >= total {
            return last.unwrap_or(sim.now);
        }
        let held = held.filter(|held| *held > sim.now);
        let next = match (sim.next_event(), held) {
            (Some(event), Some(held)) => event.min(held),
            (event, held) => event.or(held).unwrap_or(until),
        };
        if next >= until {
            return last.unwrap_or(sim.now);
        }
        assert!(next > sim.now, "{next} at {}", sim.now);
        sim.now = next;
    }
}

/// Follow-up F54, measured: 200 pages of one site, three visitors under
/// `human`, worked as the job worker works a batch, take as long as the
/// planner takes when every page may wait for as long as it must. They
/// used to take twice as long (a median of 192 minutes against 93 over 200
/// runs): the batch stood still for the whole long break of one visitor
/// whenever the other two were reading.
#[test]
fn a_batch_of_three_visitors_does_not_stand_still_for_the_long_break_of_one() {
    let start = noon();
    let world = |k: u64| {
        let views: Vec<PersonaView> = (0..3_u8)
            .map(|number| PersonaView {
                seed: Seed::from_u64(10_000 + 97 * k + u64::from(number)),
                ..persona(number)
            })
            .collect();
        let mut sim = Sim::new(views.clone());
        sim.planner = Planner::new(rules(), Seed::from_u64(500_000 + k));
        sim.planner.set_personas(views);
        sim.takes = Box::new(browsing);
        sim
    };
    let mut worked = Vec::new();
    let mut alone = Vec::new();
    for k in 0..12 {
        let mut sim = world(k);
        let ended = run_batch_as_the_worker_does(
            &mut sim,
            "example.org",
            200,
            3,
            start + SignedDuration::from_hours(30),
        );
        assert_eq!(sim.ended.len(), 200, "run {k}");
        // Refused only while all three are away: a handful of times.
        assert!(sim.refused.len() < 40, "run {k}: {}", sim.refused.len());
        worked.push((ended - start).as_secs());

        let mut sim = world(k);
        run_batch(
            &mut sim,
            "example.org",
            200,
            3,
            start + SignedDuration::from_hours(30),
        );
        assert_eq!(sim.ended.len(), 200, "run {k}");
        alone.push((sim.ended.last().unwrap().0 - start).as_secs());
    }
    worked.sort_unstable();
    alone.sort_unstable();
    let (worked, alone) = (percentile(&worked, 0.5), percentile(&alone, 0.5));
    assert!(worked * 10 <= alone * 11, "{worked} s against {alone} s");
}

/// `bare` with the rest of the shipped `human` profile.
fn rested() -> PacingProfile {
    PacingProfile {
        rest_ms: human().rest_ms,
        ..bare()
    }
}

/// One persona with work always waiting on one site, pages that take as
/// long as `takes` says, for `hours`.
fn a_sitting(pacing: PacingProfile, render: Render, takes: SignedDuration, hours: i64) -> Sim {
    let mut sim = Sim::new(vec![persona(0)]);
    sim.takes = Box::new(move |_| takes);
    sim.run_fed(
        noon() + SignedDuration::from_hours(hours),
        SignedDuration::from_hours(1),
        |sim| {
            if sim.planner.depth(Priority::Job) == 0 {
                sim.submit(Work {
                    render,
                    pacing,
                    ..work("example.org")
                });
            }
        },
    );
    sim
}

/// Follow-up F43. The gap counts from the start of a page, so after a page
/// that was read for longer than its gap the next one used to be asked for
/// in the instant the persona was done (measured: 1 to 3 ms later). With
/// the profile's rest it is asked for a drawn moment after the end.
#[test]
fn a_reader_rests_between_the_end_of_a_page_and_the_next_one() {
    assert!(human().rest_ms.is_some(), "the shipped human profile rests");
    let page = secs(35);
    let sim = a_sitting(rested(), Render::Browser, page, 12);
    assert!(sim.log.len() > 700, "{}", sim.log.len());

    let factor = pacing_factor(&persona(0).seed);
    let mut rests = Vec::new();
    let mut gap_ruled = 0;
    for pair in sim.log.windows(2) {
        let drawn = pair[0].1.next_slot - pair[0].0;
        let between = pair[1].0 - pair[0].0;
        let rest = between - page;
        // Never before the gap is over, and never in the instant the page
        // ended: the floor of the rest holds after every page.
        assert!(between >= drawn, "{between} after a gap of {drawn}");
        assert!(rest > millis(700), "the next page {rest} after the end");
        if drawn <= page {
            // The gap was over when the page ended: what followed the end
            // is the rest alone.
            rests.push(in_millis(rest));
        } else if between == drawn {
            gap_ruled += 1;
        }
    }
    // After a burst the gap and its break are longer than page and rest,
    // and then the gap is what times the next page, to the millisecond.
    assert!(gap_ruled > 20, "{gap_ruled}");

    // The rests are the profile's at this persona's pace: a median of
    // 2.2 s and a 95th percentile of 7 s, each times its factor.
    assert!(rests.len() > 500, "{}", rests.len());
    rests.sort_unstable();
    #[allow(clippy::cast_precision_loss)]
    let near = |value: i64, target: f64, tolerance: f64| {
        (value as f64 / (target * factor) - 1.0).abs() < tolerance
    };
    let median = percentile(&rests, 0.5);
    let p95 = percentile(&rests, 0.95);
    assert!(near(median, 2200.0, 0.12), "median {median} at {factor}");
    assert!(near(p95, 7000.0, 0.25), "p95 {p95} at {factor}");
    // No two pages in a row are left after the same rest.
    let in_order: Vec<SignedDuration> = sim
        .log
        .windows(2)
        .map(|pair| pair[1].0 - pair[0].0 - page)
        .collect();
    assert!(in_order.windows(2).all(|pair| pair[0] != pair[1]));
}

#[test]
fn a_profile_without_a_rest_asks_for_the_next_page_as_it_always_did() {
    // The same sitting without a rest: the next page starts when the page
    // is done or the gap is over, whichever is later, and not a
    // millisecond after. The gaps are the same ones as with a rest.
    let page = secs(35);
    let plain = a_sitting(bare(), Render::Browser, page, 3);
    for pair in plain.log.windows(2) {
        let drawn = pair[0].1.next_slot - pair[0].0;
        assert_eq!(pair[1].0 - pair[0].0, drawn.max(page));
    }
    let with_rest = a_sitting(rested(), Render::Browser, page, 3);
    let gaps = |sim: &Sim| -> Vec<SignedDuration> {
        sim.log
            .iter()
            .take(150)
            .map(|(at, dispatch)| dispatch.next_slot - *at)
            .collect()
    };
    assert_eq!(gaps(&plain), gaps(&with_rest));
    assert!(with_rest.log.len() < plain.log.len());
}

#[test]
fn on_the_http_path_the_gap_is_still_the_floor_and_the_rest_counts_from_the_end() {
    // A fetch of 300 ms: the gap from its start is usually what times the
    // next one, as before; where the rest after its end is the longer of
    // the two, the rest does.
    let fetch = millis(300);
    let sim = a_sitting(rested(), Render::Http, fetch, 24);
    assert!(sim.log.len() > 3000, "{}", sim.log.len());
    let (mut by_gap, mut by_rest) = (0_u32, 0_u32);
    for pair in sim.log.windows(2) {
        let drawn = pair[0].1.next_slot - pair[0].0;
        let between = pair[1].0 - pair[0].0;
        assert!(between >= drawn);
        assert!(between - fetch > millis(700));
        if between == drawn {
            by_gap += 1;
        } else {
            by_rest += 1;
        }
    }
    assert!(
        by_gap > 2 * by_rest,
        "{by_gap} by the gap, {by_rest} by the rest"
    );
    assert!(by_rest > 100, "{by_rest}");
}

// --- A plain client (level 0, spec §25) -------------------------------------

fn plain(domain: &str) -> Work {
    Work {
        render: Render::Http,
        plain: true,
        ..sync(domain)
    }
}

/// F659: work that only a persona still to be made could take is worth asking
/// again, at the end of its proxy's backoff or a minute on; what none of them
/// could take is not.
#[test]
fn work_is_told_when_a_persona_still_to_be_made_may_take_it() {
    let german = Coming {
        engine: Engine::Chromium,
        country: "DE".parse().ok(),
        level_one: false,
        not_before: None,
    };
    let told = |personas: Vec<PersonaView>, coming: &[Coming], change: fn(&mut Work)| {
        let mut planner = Planner::new(rules(), Seed::from_u64(1));
        planner.set_personas(personas);
        planner.set_coming(coming.to_vec());
        let mut work = work("example.org");
        work.engines = vec![Engine::Chromium];
        work.render = Render::Browser;
        change(&mut work);
        planner.submit(work, noon());
        match planner
            .plan(noon(), &facts_for(&["example.org"]))
            .as_slice()
        {
            [
                Decision::Refuse {
                    reason, retry_at, ..
                },
            ] => (*reason, *retry_at),
            other => panic!("{other:?}"),
        }
    };
    let never = (Refusal::NoPersona, None);
    let later = |after| (Refusal::NoPersona, Some(noon() + after));
    let one = std::slice::from_ref(&german);

    assert_eq!(told(Vec::new(), &[], |_| {}), never);
    assert_eq!(told(Vec::new(), one, |_| {}), later(secs(60)));
    let held = [Coming {
        not_before: Some(noon() + secs(900)),
        ..german.clone()
    }];
    assert_eq!(told(Vec::new(), &held, |_| {}), later(secs(900)));

    // Another engine, another country, another persona, no http path.
    let firefox: fn(&mut Work) = |work| work.engines = vec![Engine::Firefox];
    assert_eq!(told(Vec::new(), one, firefox), never);
    let french: fn(&mut Work) = |work| work.countries = Some(vec!["FR".parse().unwrap()]);
    assert_eq!(told(Vec::new(), one, french), never);
    let unknown = [Coming {
        country: None,
        ..german.clone()
    }];
    assert_eq!(told(Vec::new(), &unknown, french), later(secs(60)));
    assert_eq!(told(Vec::new(), one, |work| work.pin = Some(id(9))), never);
    let http: fn(&mut Work) = |work| work.render = Render::Http;
    assert_eq!(told(Vec::new(), one, http), never);

    // The one that is there has no http path, the one to come will.
    let mut browser_only = persona(0);
    browser_only.engine = Engine::Chromium;
    browser_only.http = false;
    browser_only.level_one = false;
    let there = vec![browser_only];
    assert_eq!(
        told(there.clone(), one, http),
        (Refusal::LevelUnavailable, None)
    );
    let able = [Coming {
        level_one: true,
        ..german.clone()
    }];
    assert_eq!(told(there, &able, http), later(secs(60)));
}

fn plain_dispatched(decisions: &[Decision]) -> Vec<&PlainDispatch> {
    decisions
        .iter()
        .filter_map(|decision| match decision {
            Decision::Plain(plain) => Some(plain),
            Decision::Dispatch(_) | Decision::Refuse { .. } => None,
        })
        .collect()
}

#[test]
fn a_plain_client_leaves_with_no_persona_and_is_held_by_the_sites_gates() {
    let mut planner = Planner::new(rules(), Seed::from_u64(3));
    // No persona at all: a plain client needs none.
    planner.set_personas(Vec::new());
    let first = planner.submit(plain("example.org"), noon() - secs(1));
    let decisions = planner.plan(noon(), &facts_for(&["example.org"]));
    let [Decision::Plain(left)] = decisions.as_slice() else {
        panic!("{decisions:?}");
    };
    assert_eq!(left.work, first);
    assert_eq!(left.domain, "example.org");
    assert_eq!(left.waited, secs(1));
    assert_eq!(planner.in_flight(Render::Http), 1);
    assert_eq!(planner.in_flight(Render::Browser), 0);

    // The domain's concurrency holds it as it holds personas.
    let mut tight = brisk();
    tight.domain_concurrency = 1;
    let second = planner.submit(
        Work {
            pacing: tight,
            ..plain("example.org")
        },
        noon(),
    );
    assert_eq!(planner.plan(noon(), &facts_for(&["example.org"])), []);
    assert!(planner.complete(
        left.grant,
        noon() + secs(1),
        Completion {
            courtesy: Courtesy::Answered,
            blocked: false,
            proxy_failed: false,
        },
    ));
    assert_eq!(planner.in_flight(Render::Http), 0);
    let decisions = planner.plan(noon() + secs(1), &facts_for(&["example.org"]));
    assert_eq!(plain_dispatched(&decisions).len(), 1);
    assert_eq!(plain_dispatched(&decisions)[0].work, second);
    // Reported once.
    assert!(!planner.complete(
        left.grant,
        noon() + secs(2),
        Completion {
            courtesy: Courtesy::Answered,
            blocked: false,
            proxy_failed: false,
        },
    ));
}

#[test]
fn a_plain_client_counts_toward_the_sites_rpm_with_the_personas() {
    let mut planner = Planner::new(rules(), Seed::from_u64(4));
    planner.set_personas(personas(1));
    let mut slow = brisk();
    slow.domain_rpm = 2;
    let paced = |work: Work| Work {
        pacing: slow,
        ..work
    };
    planner.submit(paced(plain("example.org")), noon());
    planner.submit(paced(sync("example.org")), noon());
    planner.submit(paced(plain("example.org")), noon());
    let decisions = planner.plan(noon(), &facts_for(&["example.org"]));
    // Two starts in the minute, one of each kind; the third waits for the
    // minute to pass.
    assert_eq!(plain_dispatched(&decisions).len(), 1);
    assert_eq!(dispatched(&decisions).len(), 1);
    assert_eq!(planner.depth(Priority::Sync), 1);
    assert_eq!(
        planner.wake_at(),
        Some(noon() + SignedDuration::from_mins(1))
    );
}

#[test]
#[allow(clippy::too_many_lines)] // A stop, a pause, its end, a trial under way, server errors: one client.
fn a_plain_client_is_refused_by_a_stop_and_a_paused_site_and_is_never_a_trial() {
    let mut planner = Planner::new(rules(), Seed::from_u64(5));
    planner.set_personas(Vec::new());
    planner.set_stop(Some(Refusal::EgressUnsafe));
    planner.submit(plain("example.org"), noon());
    let decisions = planner.plan(noon(), &facts_for(&["example.org"]));
    assert!(
        matches!(
            decisions.as_slice(),
            [Decision::Refuse {
                reason: Refusal::EgressUnsafe,
                ..
            }]
        ),
        "{decisions:?}"
    );
    planner.set_stop(None);

    // While a breaker's pause runs the plain client is refused with the
    // pause's end; once it has run out and the breaker waits for its one
    // trial, the plain client does not take it and goes on (F126).
    let breaker_rules = BreakerRules {
        threshold: 5,
        pause: StdDuration::from_mins(30),
        max_pause: StdDuration::from_hours(6),
        trial_timeout: StdDuration::from_mins(5),
    };
    let mut breaker = DomainBreaker::closed("example.org", noon() - SignedDuration::from_hours(2));
    for minute in 0..5 {
        breaker.record_block(
            noon() - SignedDuration::from_hours(1) + SignedDuration::from_mins(minute),
            &breaker_rules,
        );
    }
    let until = breaker.paused_until.unwrap();
    assert!(until < noon());
    let mut facts = facts_for(&["example.org"]);
    if let Some(known) = facts.get_mut("example.org") {
        known.breaker = Some(breaker);
    }
    let during = until - SignedDuration::from_mins(10);
    planner.submit(plain("example.org"), during);
    let decisions = planner.plan(during, &facts);
    assert!(
        matches!(
            decisions.as_slice(),
            [Decision::Refuse {
                reason: Refusal::DomainPaused,
                retry_at: Some(at),
                ..
            }] if *at == until
        ),
        "{decisions:?}"
    );
    // policy-03: after the pause, with no trial under way, it goes.
    planner.submit(plain("example.org"), noon());
    let decisions = planner.plan(noon(), &facts);
    let [Decision::Plain(left)] = decisions.as_slice() else {
        panic!("{decisions:?}");
    };
    // A plain dispatch carries no trial: the breaker still waits for one.
    planner.complete(
        left.grant,
        noon(),
        Completion {
            courtesy: Courtesy::Answered,
            blocked: false,
            proxy_failed: false,
        },
    );
    // And while a persona's trial is under way, too.
    if let Some(known) = facts.get_mut("example.org")
        && let Some(breaker) = known.breaker.as_mut()
    {
        breaker.begin_trial(noon());
    }
    planner.submit(plain("example.org"), noon() + secs(1));
    let decisions = planner.plan(noon() + secs(1), &facts);
    assert!(
        matches!(decisions.as_slice(), [Decision::Plain(_)]),
        "{decisions:?}"
    );
    // Server errors in a row hold it too.
    let mut planner = Planner::new(rules(), Seed::from_u64(6));
    planner.set_personas(Vec::new());
    for second in 0..3 {
        planner.submit(plain("example.org"), noon() + secs(second));
        let decisions = planner.plan(noon() + secs(second), &facts_for(&["example.org"]));
        let [Decision::Plain(left)] = decisions.as_slice() else {
            panic!("{decisions:?}");
        };
        planner.complete(
            left.grant,
            noon() + secs(second),
            Completion {
                courtesy: Courtesy::ServerError,
                blocked: false,
                proxy_failed: false,
            },
        );
    }
    planner.submit(plain("example.org"), noon() + secs(3));
    assert_eq!(
        planner.plan(noon() + secs(3), &facts_for(&["example.org"])),
        []
    );
    assert!(
        planner
            .server_error_pause("example.org", noon() + secs(3))
            .is_some()
    );
}

/// The first dispatch the planner makes for what waits, looking every
/// 100 ms from `from` for a minute: starts of other personas are spaced.
fn first_dispatch(
    planner: &mut Planner,
    facts: &HashMap<String, DomainFacts>,
    from: Timestamp,
) -> (Timestamp, Dispatch) {
    let mut at = from;
    while at < from + secs(60) {
        if let Some(dispatch) = dispatched(&planner.plan(at, facts)).first() {
            return (at, (*dispatch).clone());
        }
        at += millis(100);
    }
    panic!("nothing left within a minute of {from}");
}

#[test]
fn synchronous_requests_that_wait_together_keep_to_the_domains_concurrency() {
    // F106 (sched-01): eight synchronous fetches of one site at once, a
    // gap of seconds, no break anywhere. With one seat on the domain, one
    // address reads all eight at its gap; before, every persona of the pool
    // took a turn, long before `visitor_wait`.
    for seats in [1_u32, 2] {
        let profile = PacingProfile {
            domain_concurrency: seats,
            ..brisk()
        };
        let mut sim = Sim::new(personas(4));
        sim.takes = Box::new(|_| millis(800));
        for _ in 0..8 {
            sim.submit(Work {
                pacing: profile,
                ..sync("example.org")
            });
        }
        sim.run_until(noon() + secs(120));

        assert_eq!(sim.log.len(), 8, "{seats} seats");
        assert!(sim.refused.is_empty(), "{:?}", sim.refused);
        let readers: BTreeSet<PersonaId> = sim.log.iter().map(|(_, d)| d.persona).collect();
        assert_eq!(readers.len(), seats as usize, "{seats} seats: {readers:?}");
        // Each reader keeps its own gap: a floor of 2 s at its pace.
        for reader in &readers {
            let starts: Vec<Timestamp> = sim.starts_of(*reader).iter().map(|(at, _)| *at).collect();
            for pair in starts.windows(2) {
                assert!(pair[1] - pair[0] >= millis(1600), "{starts:?}");
            }
        }
    }
}

#[test]
fn a_synchronous_request_goes_past_the_seats_only_for_a_break_it_would_wait_out() {
    // F106: the one exception to `domain_concurrency` is a visitor's break
    // that does not end within `visitor_wait`. A visitor in its gap is
    // waited for, however long the gap: here twenty seconds.
    let slow = PacingProfile {
        gap_ms: Distribution::Uniform(Uniform {
            min: 20_000.0,
            max: 20_000.0,
        }),
        domain_concurrency: 1,
        ..brisk()
    };
    let mut sim = Sim::new(personas(3));
    sim.takes = Box::new(|_| millis(400));
    sim.submit(Work {
        pacing: slow,
        ..sync("example.org")
    });
    sim.settle();
    let visitor = sim.log[0].1.persona;
    assert!(!sim.log[0].1.ends_burst);
    sim.now += secs(1);
    sim.settle();
    sim.submit(Work {
        pacing: slow,
        ..sync("example.org")
    });
    sim.settle();
    // Nobody else starts a visit: the request waits for the visitor's slot.
    assert_eq!(sim.log.len(), 1);
    sim.run_until(noon() + secs(40));
    assert_eq!(sim.log.len(), 2);
    assert_eq!(sim.log[1].1.persona, visitor);
    assert!(
        sim.log[1].0 - sim.log[0].0 >= secs(15),
        "{:?}",
        sim.log[1].0
    );
}

#[test]
fn with_nobody_ready_work_is_refused_with_a_moment_to_ask_again() {
    // F107 (sched-04): every persona cools for its proxy's backoff. That
    // is a state of now: the refusal names when to ask again, and a job
    // waits instead of failing.
    let mut unready = personas(3);
    for view in &mut unready {
        view.ready = false;
    }
    let mut sim = Sim::new(unready);
    let job = sim.submit(work("example.org"));
    let caller = sim.submit(sync("example.org"));
    let pinned = sim.submit(Work {
        pin: Some(id(1)),
        ..work("example.org")
    });
    // Nobody could ever serve a request for a country none has.
    let nowhere = sim.submit(Work {
        countries: Some(vec!["FR".parse().unwrap()]),
        ..work("example.org")
    });
    sim.settle();

    let again = Some(noon() + SignedDuration::from_mins(1));
    let refused: HashMap<Ticket, (Refusal, Option<Timestamp>)> = sim
        .refused
        .iter()
        .map(|(_, ticket, reason, retry_at)| (*ticket, (*reason, *retry_at)))
        .collect();
    assert_eq!(refused[&job], (Refusal::NoPersona, again));
    assert_eq!(refused[&caller], (Refusal::NoPersona, again));
    assert_eq!(refused[&pinned], (Refusal::NoPersona, again));
    assert_eq!(refused[&nowhere], (Refusal::NoPersona, None));
    assert_eq!(sim.log.len(), 0);

    // The proxies are back: the same work leaves.
    sim.planner.set_personas(personas(3));
    sim.now += SignedDuration::from_mins(1);
    sim.submit(work("example.org"));
    sim.settle();
    assert_eq!(sim.log.len(), 1);
}

#[test]
fn a_persona_whose_proxy_failed_leaves_and_is_taken_only_when_no_other_could_be() {
    // F108 (sched-05): an attempt that failed at the persona's proxy is
    // nothing of the site's. It pauses nothing, ends the persona's visit,
    // and the next work goes to a persona whose proxy carries traffic.
    let facts = facts_for(&["example.org"]);
    let mut planner = Planner::new(rules(), Seed::from_u64(5));
    planner.set_personas(personas(3));
    planner.submit(work("example.org"), noon());
    let (_, first) = first_dispatch(&mut planner, &facts, noon());
    let failed = first.persona;
    let at = noon() + secs(1);
    assert!(planner.complete(
        first.grant,
        at,
        Completion {
            courtesy: Courtesy::NotTheSite,
            blocked: false,
            proxy_failed: true,
        },
    ));
    assert_eq!(planner.server_error_pause("example.org", at), None);
    assert_eq!(planner.visitors("example.org", at), 0);

    // By the score the failed persona would come first: the others read
    // the site within the hour.
    let mut facts = facts;
    for number in 0..3 {
        let persona = id(number);
        if persona != failed {
            let mut state = PersonaDomainState::new(persona, "example.org");
            state.last_request_at = Some(noon());
            facts
                .get_mut("example.org")
                .unwrap()
                .states
                .insert(persona, state);
        }
    }
    // Ten seconds on, its own gap is long over.
    let later = at + secs(10);
    planner.submit(work("example.org"), later);
    let (left, next) = first_dispatch(&mut planner, &facts, later);
    assert_ne!(next.persona, failed);
    assert!(left - later < secs(5), "{left}");
    planner.complete(next.grant, left, Completion::of(Courtesy::Answered));

    // When nobody else may take the work, the persona is taken after all;
    // an answer through its proxy makes it trusted again.
    let others: Vec<PersonaId> = (0..3)
        .map(id)
        .filter(|persona| *persona != failed)
        .collect();
    planner.submit(
        Work {
            exclude: others,
            ..work("other.example")
        },
        left,
    );
    let facts = facts_for(&["example.org", "other.example"]);
    let (back, only) = first_dispatch(&mut planner, &facts, left);
    assert_eq!(only.persona, failed);
    planner.complete(only.grant, back, Completion::of(Courtesy::Answered));
    // Visiting again, it is the site's visitor as before.
    planner.submit(work("other.example"), back);
    let (_, again) = first_dispatch(&mut planner, &facts, back + secs(5));
    assert_eq!(again.persona, failed);

    // Without the proxy at fault, the same failure is the site's server
    // error: the row counts.
    let mut planner = Planner::new(rules(), Seed::from_u64(5));
    planner.set_personas(personas(3));
    let facts = facts_for(&["example.org"]);
    let mut at = noon();
    for _ in 0..3 {
        planner.submit(work("example.org"), at);
        let (left, dispatch) = first_dispatch(&mut planner, &facts, at);
        planner.complete(dispatch.grant, left, Completion::of(Courtesy::ServerError));
        at = left + secs(5);
    }
    assert!(planner.server_error_pause("example.org", at).is_some());
}

/// A planner of two personas whose first attempt on `example.org` failed
/// at its proxy at the moment returned: the persona that failed, the
/// other, and the moment.
fn one_failed_at_its_proxy() -> (Planner, PersonaId, PersonaId, Timestamp) {
    let facts = facts_for(&["example.org"]);
    let mut planner = Planner::new(rules(), Seed::from_u64(5));
    planner.set_personas(personas(2));
    planner.submit(work("example.org"), noon());
    let (_, first) = first_dispatch(&mut planner, &facts, noon());
    let at = noon() + secs(1);
    assert!(planner.complete(
        first.grant,
        at,
        Completion {
            courtesy: Courtesy::NotTheSite,
            blocked: false,
            proxy_failed: true,
        },
    ));
    let other = if first.persona == id(0) { id(1) } else { id(0) };
    (planner, first.persona, other, at)
}

#[test]
fn a_persona_whose_proxy_failed_is_taken_when_the_other_cannot_start_for_hours() {
    // F108, review: the other persona cools for six hours after a block. A
    // persona that is only suspect for five minutes is not set aside for
    // it: a job that would give up after ten minutes leaves at once on the
    // suspect, and is never refused with the other's time.
    let (mut planner, failed, other, at) = one_failed_at_its_proxy();
    let mut facts = facts_for(&["example.org"]);
    let mut cooling = PersonaDomainState::new(other, "example.org");
    cooling.cooldown_until = Some(at + SignedDuration::from_hours(6));
    facts
        .get_mut("example.org")
        .unwrap()
        .states
        .insert(other, cooling);
    let asked = at + secs(10);
    planner.submit(
        Work {
            give_up_at: Some(asked + SignedDuration::from_mins(10)),
            ..work("example.org")
        },
        asked,
    );
    let mut now = asked;
    let left = loop {
        let decisions = planner.plan(now, &facts);
        assert!(
            !decisions
                .iter()
                .any(|decision| matches!(decision, Decision::Refuse { .. })),
            "refused at {now}: {decisions:?}"
        );
        if let Some(dispatch) = dispatched(&decisions).first() {
            break ((*dispatch).clone(), now);
        }
        assert!(now < asked + secs(60), "nothing left within a minute");
        now += millis(100);
    };
    assert_eq!(left.0.persona, failed);
    assert!(left.1 - asked < secs(5), "{}", left.1);
}

#[test]
fn a_job_waits_for_the_persona_that_is_known_to_be_back_first() {
    // F537: one persona cools for six hours, the other's proxy is in a
    // backoff that ends in a minute. The job was told to come back in six
    // hours, and its site stood still until then.
    let now = noon();
    let hours = |count| now + SignedDuration::from_hours(count);
    let refused = |views: Vec<PersonaView>, own: Option<Timestamp>, order: Work| {
        let mut sim = Sim::new(views);
        sim.state(id(0), "example.org").cooldown_until = Some(hours(6));
        sim.state(id(1), "example.org").cooldown_until = own;
        sim.submit(order);
        sim.settle();
        assert_eq!(sim.log.len(), 0);
        let told = sim.refused.first().map(|(_, _, reason, at)| {
            assert_eq!(*reason, Refusal::NoPersona);
            at.unwrap()
        });
        (told, sim.planner.wake_at())
    };
    let away = |ready_at| {
        let mut views = personas(2);
        views[1].ready = false;
        views[1].ready_at = ready_at;
        views
    };
    let patient = |wait| Work {
        give_up_at: Some(now + wait),
        ..work("example.org")
    };
    let soon = now + secs(60);
    // Within the job's patience it waits, and looks again then.
    let (told, wake) = refused(away(Some(soon)), None, patient(secs(300)));
    assert_eq!(told, None);
    assert!(wake.is_some_and(|wake| wake <= soon), "{wake:?}");
    // The backoff is over and its probe has not come yet: in a minute.
    let (told, wake) = refused(away(Some(now - secs(1))), None, patient(secs(300)));
    assert_eq!(told, None);
    assert!(wake.is_some_and(|wake| wake <= soon), "{wake:?}");
    // Nobody knows when it is back: the job is told what is known (F130).
    let (told, _) = refused(away(None), None, patient(secs(300)));
    assert_eq!(told, Some(hours(6)));
    // Past it, the job is told that moment.
    let told = |views, own, order| refused(views, own, order).0;
    assert_eq!(told(away(Some(soon)), None, patient(secs(30))), Some(soon));
    // Not before its own cooling on the site is over.
    let both = told(away(Some(soon)), Some(hours(2)), patient(secs(300)));
    assert_eq!(both, Some(hours(2)));
    // Back later than the first: as before.
    let first = told(away(Some(hours(7))), None, patient(secs(300)));
    assert_eq!(first, Some(hours(6)));
    // A job wakes nobody: one that is asleep then is back in its morning.
    let mut views = away(Some(soon));
    views[1].timezone = "America/Los_Angeles".to_owned();
    let up = day::next_up(&views[1].seed, soon, &views[1].timezone, &day_rules());
    assert!(up > hours(1) && up < hours(6), "{up}");
    let order = Work {
        active_hours: ActiveHoursMode::Prefer,
        ..patient(secs(300))
    };
    assert_eq!(told(views, None, order), Some(up));
    // A job that has the visitors it may have waits for them.
    let mut sim = Sim::new(away(Some(soon)));
    let slow = PacingProfile {
        gap_ms: Distribution::Uniform(Uniform {
            min: 1_800_000.0,
            max: 1_800_000.0,
        }),
        ..brisk()
    };
    let order = |now: Timestamp| Work {
        pacing: slow,
        visitors: Some(Visitors {
            known: vec![id(0)],
            max: 1,
        }),
        give_up_at: Some(now + secs(300)),
        ..work("example.org")
    };
    sim.submit(order(now));
    sim.run_until(now + secs(10));
    assert_eq!(sim.log.len(), 1);
    sim.submit(order(sim.now));
    sim.settle();
    let (_, _, _, at) = sim.refused[0];
    assert!(at.unwrap() > now + secs(1000), "{at:?}");
}

/// `count` personas, of whom persona 1 is asleep at noon in Berlin, and a
/// synchronous request that prefers whoever is awake, which failed at its proxy
/// at the moment returned: the planner and the persona it failed on.
fn one_failed_beside_a_sleeper(count: u8) -> (Planner, PersonaId, Timestamp) {
    let mut views = personas(count);
    views[1].timezone = "America/Los_Angeles".to_owned();
    let mut planner = Planner::new(rules(), Seed::from_u64(5));
    planner.set_personas(views);
    let (failed, at) = fails_at_its_proxy(&mut planner, ActiveHoursMode::Prefer, noon());
    assert_ne!(failed, id(1));
    (planner, failed, at)
}

/// A synchronous request of `example.org` that fails at its proxy a second
/// after it left: on whom, and when.
fn fails_at_its_proxy(
    planner: &mut Planner,
    active_hours: ActiveHoursMode,
    from: Timestamp,
) -> (PersonaId, Timestamp) {
    let order = Work {
        active_hours,
        ..sync("example.org")
    };
    planner.submit(order, from);
    let (left, dispatch) = first_dispatch(planner, &facts_for(&["example.org"]), from);
    let at = left + secs(1);
    let failure = Completion {
        courtesy: Courtesy::NotTheSite,
        blocked: false,
        proxy_failed: true,
    };
    assert!(planner.complete(dispatch.grant, at, failure));
    (dispatch.persona, at)
}

#[test]
fn a_persona_whose_proxy_failed_once_goes_before_one_that_would_be_woken() {
    // F539: a sleeper is no other that could start (spec §8.2).
    let prefers = || Work {
        active_hours: ActiveHoursMode::Prefer,
        ..sync("example.org")
    };
    let facts = facts_for(&["example.org"]);

    // The suspect, which is awake, takes the next page once its gap is over.
    let (mut planner, failed, at) = one_failed_beside_a_sleeper(2);
    let asked = at + secs(10);
    planner.submit(prefers(), asked);
    let (_, next) = first_dispatch(&mut planner, &facts, asked);
    assert_eq!((next.persona, next.woken), (failed, false));

    // A third that is awake and no suspect goes before it.
    let (mut planner, failed, at) = one_failed_beside_a_sleeper(3);
    let asked = at + secs(10);
    planner.submit(prefers(), asked);
    let (_, next) = first_dispatch(&mut planner, &facts, asked);
    let third = if failed == id(0) { id(2) } else { id(0) };
    assert_eq!((next.persona, next.woken), (third, false));

    // While the suspect cools on the site for hours, the sleeper is woken.
    let (mut planner, failed, at) = one_failed_beside_a_sleeper(2);
    let asked = at + secs(10);
    let mut cools = facts_for(&["example.org"]);
    let mut cooling = PersonaDomainState::new(failed, "example.org");
    cooling.cooldown_until = Some(at + SignedDuration::from_hours(6));
    let states = &mut cools.get_mut("example.org").unwrap().states;
    states.insert(failed, cooling);
    planner.submit(prefers(), asked);
    let (_, next) = first_dispatch(&mut planner, &cools, asked);
    assert_eq!((next.persona, next.woken), (id(1), true));

    // Where the hours are kept, one that is up before the suspicion ends is
    // such an other: the suspect stays aside until then.
    let mut views = personas(2);
    views[1].timezone = "America/Los_Angeles".to_owned();
    let up = day::next_up(&views[1].seed, noon(), &views[1].timezone, &day_rules());
    let mut planner = Planner::new(rules(), Seed::from_u64(5));
    planner.set_personas(views);
    let from = up - secs(60);
    let (failed, at) = fails_at_its_proxy(&mut planner, ActiveHoursMode::Enforce, from);
    assert_eq!(failed, id(0));
    let asked = at + secs(10);
    let kept = Work {
        active_hours: ActiveHoursMode::Enforce,
        ..sync("example.org")
    };
    planner.submit(kept, asked);
    let (left, next) = first_dispatch(&mut planner, &facts, asked);
    assert_eq!((next.persona, next.woken), (id(1), false));
    assert!(left >= up, "{left} {up}");
}

#[test]
fn at_night_a_healthy_sleeper_goes_before_one_whose_proxy_failed() {
    // F619: 03:00 in Berlin, all are asleep and a synchronous request wakes
    // one. The one whose proxy failed is the best by its country, and is set
    // aside for the others all the same, until the suspicion ends.
    let night = "2026-07-14T01:00:00Z".parse::<Timestamp>().unwrap();
    let mut views = personas(3);
    for view in &mut views[1..] {
        view.country = "FR".parse().ok();
    }
    let order = || Work {
        active_hours: ActiveHoursMode::Prefer,
        prefer_countries: vec!["DE".parse().unwrap()],
        ..sync("example.org")
    };
    let facts = facts_for(&["example.org"]);
    let mut planner = Planner::new(rules(), Seed::from_u64(5));
    planner.set_personas(views);
    planner.submit(order(), night);
    let (left, first) = first_dispatch(&mut planner, &facts, night);
    assert_eq!((first.persona, first.woken), (id(0), true));
    let failed = left + secs(1);
    let failure = Completion {
        courtesy: Courtesy::NotTheSite,
        blocked: false,
        proxy_failed: true,
    };
    assert!(planner.complete(first.grant, failed, failure));

    let asked = failed + secs(30);
    planner.submit(order(), asked);
    let (_, next) = first_dispatch(&mut planner, &facts, asked);
    assert!(next.woken);
    assert_ne!(next.persona, id(0));
}

#[test]
fn work_set_aside_from_a_suspect_persona_looks_again_when_the_suspicion_ends() {
    // F108, review: the other persona is reading another site, so the work
    // waits for it, and only an attempt's end would plan again. The
    // planner wakes when the suspicion ends, and the persona that failed
    // takes the work then if the other is still reading.
    let (mut planner, failed, other, at) = one_failed_at_its_proxy();
    let facts = facts_for(&["example.org", "other.example"]);
    planner.submit(
        Work {
            pin: Some(other),
            ..work("other.example")
        },
        at,
    );
    let (_, reading) = first_dispatch(&mut planner, &facts, at);
    assert_eq!(reading.persona, other);

    let asked = at + secs(10);
    planner.submit(work("example.org"), asked);
    assert_eq!(dispatched(&planner.plan(asked, &facts)).len(), 0);
    let cleared = at + PROXY_SUSPICION;
    assert!(
        planner.wake_at().is_some_and(|wake| wake <= cleared),
        "{:?}",
        planner.wake_at()
    );
    let (left, taken) = first_dispatch(&mut planner, &facts, cleared);
    assert_eq!(taken.persona, failed);
    assert_eq!(left, cleared);
}

#[test]
fn a_visitor_on_the_last_page_of_its_burst_is_waited_for() {
    // F538: two seats on the domain and every page the end of a burst. One
    // visitor is on its break, the other is reading its page: a synchronous
    // request waits for that one. Once both are on a break it goes past them.
    let one_page = PacingProfile {
        burst_pages: IntRange { min: 1, max: 1 },
        burst_break_ms: Distribution::Uniform(Uniform {
            min: 600_000.0,
            max: 600_000.0,
        }),
        domain_concurrency: 2,
        ..brisk()
    };
    let order = || Work {
        pacing: one_page,
        ..sync("example.org")
    };
    let mut sim = Sim::new(personas(3));
    let mut long = false;
    sim.takes = Box::new(move |_| {
        let takes = if long { secs(60) } else { secs(1) };
        long = true;
        takes
    });
    sim.submit(order());
    sim.submit(order());
    sim.run_until(noon() + secs(20));
    assert_eq!((sim.log.len(), sim.ended.len()), (2, 1));
    sim.submit(order());
    sim.run_until(noon() + secs(120));
    assert_eq!(sim.log.len(), 3);
    let (page_ends, reader, _) = &sim.ended[1];
    assert_eq!(reader.persona, sim.log[1].1.persona);
    assert!(sim.log[2].0 >= *page_ends, "{} {page_ends}", sim.log[2].0);
    let readers: BTreeSet<PersonaId> = sim.log.iter().map(|(_, one)| one.persona).collect();
    assert_eq!(readers.len(), 3);
}

#[test]
fn a_visitor_that_reads_another_site_in_its_break_is_on_its_break() {
    // F618: the domain's one visitor is on its break there and reads another
    // site meanwhile. A synchronous request goes past it at once, as past any
    // break; so does a flow that comes to the domain later.
    let one_page = PacingProfile {
        burst_pages: IntRange { min: 1, max: 1 },
        burst_break_ms: Distribution::Uniform(Uniform {
            min: 600_000.0,
            max: 600_000.0,
        }),
        domain_concurrency: 1,
        ..brisk()
    };
    let page = Work {
        pacing: one_page,
        ..sync("example.org")
    };
    let flow = Work {
        legs: vec![Leg {
            pacing: one_page,
            ..leg("example.org")
        }],
        ..sync("shop.example")
    };
    for next in [page.clone(), flow] {
        let mut sim = Sim::new(personas(3));
        sim.takes = Box::new(|dispatch| match dispatch.domain.as_str() {
            "other.example" => secs(120),
            _ => secs(1),
        });
        sim.submit(page.clone());
        sim.run_until(noon() + secs(10));
        let visitor = sim.log[0].1.persona;
        sim.submit(Work {
            pin: Some(visitor),
            ..sync("other.example")
        });
        sim.run_until(noon() + secs(30));
        assert_eq!((sim.log.len(), sim.ended.len()), (2, 1));
        sim.submit(next);
        sim.run_until(noon() + secs(60));
        assert_eq!(sim.log.len(), 3);
        assert_ne!(sim.log[2].1.persona, visitor);
    }
}

#[test]
fn a_synchronous_request_no_visitor_could_take_starts_a_visit_of_its_own() {
    // F106, review: with one seat on the domain and its visitor in a gap,
    // a synchronous request that excludes the visitor has nobody to wait
    // for: it starts a visit of another persona at once, as for a break.
    // A request the visitor could take waits for it instead.
    let slow = PacingProfile {
        gap_ms: Distribution::Uniform(Uniform {
            min: 20_000.0,
            max: 20_000.0,
        }),
        domain_concurrency: 1,
        ..brisk()
    };
    let mut sim = Sim::new(personas(3));
    sim.takes = Box::new(|_| millis(400));
    sim.submit(Work {
        pacing: slow,
        ..sync("example.org")
    });
    sim.settle();
    let visitor = sim.log[0].1.persona;
    sim.now += secs(1);
    sim.settle();
    sim.submit(Work {
        pacing: slow,
        exclude: vec![visitor],
        ..sync("example.org")
    });
    sim.run_until(noon() + secs(10));
    // It left on another persona, kept apart from the first start only,
    // long before the visitor's slot twenty seconds on.
    assert_eq!(sim.log.len(), 2);
    assert_ne!(sim.log[1].1.persona, visitor);
    assert!(sim.log[1].0 < noon() + secs(10), "{:?}", sim.log[1].0);
}

// --- a flow that reaches more than one site (F101) ---------------------

fn leg(domain: &str) -> Leg {
    Leg {
        domain: domain.to_owned(),
        pacing: brisk(),
        active_hours: ActiveHoursMode::Ignore,
        breaker_threshold: 5,
        breaker_pause: StdDuration::from_mins(30),
    }
}

/// A flow that starts on `first` and goes on to `later`.
fn flow_to(first: &str, later: &str) -> Work {
    Work {
        legs: vec![leg(later)],
        ..sync(first)
    }
}

/// F589: a persona whose gap ends after its bedtime reads in the morning, and
/// that is the moment named, not one at which it is asleep.
#[test]
fn the_moment_to_ask_again_is_never_one_in_bed() {
    let rules = day_rules();
    for (priority, active_hours) in [
        (Priority::Job, ActiveHoursMode::Prefer),
        (Priority::Sync, ActiveHoursMode::Enforce),
    ] {
        let mut sim = Sim::new(personas(1));
        let seed = Seed::from_u64(0);
        let to_bed = DayBook::new(rules).to_bed(&seed, noon(), "Europe/Berlin");
        let to_bed = to_bed.unwrap();
        sim.now = to_bed - SignedDuration::from_mins(5);
        let page = Work {
            priority,
            active_hours,
            pacing: PacingProfile {
                gap_ms: Distribution::Uniform(Uniform {
                    min: 600_000.0,
                    max: 600_000.0,
                }),
                ..brisk()
            },
            ..work("example.org")
        };
        sim.submit(page.clone());
        sim.settle();
        assert_eq!(sim.log.len(), 1);
        sim.run_until(sim.now + secs(30));
        let second = sim.submit(Work {
            give_up_at: Some(sim.now + secs(60)),
            ..page
        });
        sim.settle();
        let morning = day::next_up(&seed, to_bed, "Europe/Berlin", &rules);
        assert!(morning > to_bed);
        let refused = sim.refused.last().copied().unwrap();
        let expected = (sim.now, second, Refusal::NoPersona, Some(morning));
        assert_eq!(refused, expected);
    }
}

fn opened(domain: &str, until: Timestamp) -> DomainBreaker {
    let mut breaker = DomainBreaker::closed(domain, noon());
    breaker.state = BreakerState::Open;
    breaker.paused_until = Some(until);
    breaker.trips = 1;
    breaker
}

#[test]
fn a_flows_later_site_that_is_paused_refuses_the_flow_and_a_half_open_one_takes_it_as_its_trial() {
    let mut sim = Sim::new(personas(2));
    let until = noon() + SignedDuration::from_mins(30);
    sim.facts
        .entry("pay.example".to_owned())
        .or_default()
        .breaker = Some(opened("pay.example", until));

    let paused = sim.submit(flow_to("shop.example", "pay.example"));
    sim.settle();

    // As a fetch of the later site would be: refused at once, with the end
    // of the pause; the first site's own breaker is closed.
    assert_eq!(
        sim.refused,
        [(noon(), paused, Refusal::DomainPaused, Some(until))]
    );
    assert_eq!(sim.log.len(), 0);

    // After the pause the flow is the later site's one trial. Another that
    // is looked at beside it is told when the trial is over at the latest
    // (F561).
    sim.now = until + secs(1);
    sim.submit(flow_to("shop.example", "pay.example"));
    let beside = sim.submit(flow_to("shop.example", "pay.example"));
    sim.settle();
    let trial_over = Some(sim.now + SignedDuration::from_mins(10));
    assert_eq!(
        sim.refused[1..],
        [(sim.now, beside, Refusal::DomainPaused, trial_over)]
    );
    let [(_, dispatch)] = sim.log.as_slice() else {
        panic!("one flow, not {:?}", sim.log);
    };
    assert!(!dispatch.trial);
    assert_eq!(dispatch.legs.len(), 1);
    assert_eq!(dispatch.legs[0].domain, "pay.example");
    assert!(dispatch.legs[0].trial);
    assert_eq!(dispatch.legs[0].breaker.threshold, 5);
    assert!(dispatch.legs[0].starts_visit);
}

#[test]
fn a_flow_waits_for_the_facts_of_every_site_it_reaches() {
    let mut planner = Planner::new(rules(), Seed::from_u64(7));
    planner.set_personas(personas(1));
    let ticket = planner.submit(flow_to("shop.example", "pay.example"), noon());

    assert_eq!(
        planner.domains_waiting(),
        ["pay.example".to_owned(), "shop.example".to_owned()]
    );
    // Without what is stored about the later site nothing is decided.
    assert_eq!(planner.plan(noon(), &facts_for(&["shop.example"])), []);
    let decisions = planner.plan(noon(), &facts_for(&["shop.example", "pay.example"]));
    let [dispatch] = dispatched(&decisions)[..] else {
        panic!("one dispatch, not {decisions:?}");
    };
    assert_eq!(dispatch.work, ticket);
}

#[test]
fn a_persona_that_cools_on_a_flows_later_site_is_not_sent_there() {
    let mut sim = Sim::new(personas(2));
    let (cooling, other) = (id(0), id(1));
    sim.state(cooling, "pay.example").cooldown_until =
        Some(noon() + SignedDuration::from_hours(20));
    // Nothing keeps it from the first site: alone, it would be chosen as
    // readily as the other.
    sim.state(cooling, "shop.example");

    for _ in 0..4 {
        sim.submit(flow_to("shop.example", "pay.example"));
        sim.run_until(sim.now + secs(30));
    }

    assert_eq!(sim.log.len(), 4);
    assert!(
        sim.log
            .iter()
            .all(|(_, dispatch)| dispatch.persona == other),
        "{:?}",
        sim.log
    );
    // With the cooling persona alone the flow waits for the end of its
    // cooldown there, and a job that waits that long is given up.
    let mut alone = Sim::new(vec![persona(0)]);
    alone.state(cooling, "pay.example").cooldown_until =
        Some(noon() + SignedDuration::from_hours(20));
    let refused = alone.submit(Work {
        give_up_at: Some(noon() + SignedDuration::from_hours(1)),
        ..flow_to("shop.example", "pay.example")
    });
    alone.settle();
    assert_eq!(
        alone.refused,
        [(
            noon(),
            refused,
            Refusal::NoPersona,
            Some(noon() + SignedDuration::from_hours(20))
        )]
    );
}

#[test]
fn a_flow_keeps_the_personas_gap_and_the_limits_of_its_later_site() {
    // One persona read a page of the later site a moment ago: the flow
    // that goes there waits for the persona's gap there to run out, though
    // the persona never read the first site.
    let mut sim = Sim::new(vec![persona(0)]);
    sim.submit(sync("pay.example"));
    sim.settle();
    let first = sim.log[0].1.clone();
    sim.run_until(noon() + secs(1));
    sim.submit(flow_to("shop.example", "pay.example"));
    sim.run_until(noon() + secs(60));
    let starts = sim.starts_of(id(0));
    assert_eq!(starts.len(), 2, "{starts:?}");
    let (at, flow) = starts[1];
    assert_eq!(flow.domain, "shop.example");
    assert!(*at >= first.next_slot, "{at} before {}", first.next_slot);
    // The flow's page there is booked on the site's pacing: the next page
    // of the persona there waits for a gap after it.
    assert!(!flow.legs[0].starts_visit);

    // The later site's concurrency holds the flow while another persona's
    // page of it is under way, and lets it go when that page is over.
    let single = PacingProfile {
        domain_concurrency: 1,
        ..brisk()
    };
    let mut busy = Sim::new(personas(2));
    busy.takes = Box::new(|dispatch| {
        if dispatch.domain == "pay.example" {
            secs(20)
        } else {
            secs(10)
        }
    });
    busy.submit(Work {
        pacing: single,
        ..sync("pay.example")
    });
    busy.settle();
    busy.submit(Work {
        legs: vec![Leg {
            pacing: single,
            ..leg("pay.example")
        }],
        ..sync("shop.example")
    });
    busy.run_until(noon() + secs(25));
    let flow_start = busy
        .log
        .iter()
        .find(|(_, dispatch)| dispatch.domain == "shop.example")
        .map(|(at, _)| *at)
        .expect("the flow left");
    assert!(flow_start >= noon() + secs(20), "{flow_start}");
    // While the flow is under way it counts on the later site: a page of
    // that site waits for its end.
    let after = busy.submit(Work {
        pacing: single,
        ..sync("pay.example")
    });
    busy.run_until(noon() + secs(80));
    let page = busy
        .log
        .iter()
        .find(|(_, dispatch)| dispatch.work == after)
        .map(|(at, _)| *at)
        .expect("the page left");
    assert!(page >= flow_start + secs(10), "{page} {flow_start}");
}

/// The world of QA round two's pool-01: five personas whose exits lie in
/// three /24s and four autonomous systems, as the health probe reads them.
///
/// | persona | exit | ASN |
/// |---|---|---|
/// | 0 | 203.0.113.10 | AS64501 |
/// | 1 | 203.0.113.20 | AS64501 |
/// | 2 | 198.51.100.30 | AS64502 |
/// | 3 | 192.0.2.40 | AS64501 |
/// | 4 | 198.51.100.50 | AS64503 |
fn five_exits() -> Vec<PersonaView> {
    let exits = [
        ([203, 0, 113, 10], "AS64501"),
        ([203, 0, 113, 20], "AS64501"),
        ([198, 51, 100, 30], "AS64502"),
        ([192, 0, 2, 40], "AS64501"),
        ([198, 51, 100, 50], "AS64503"),
    ];
    exits
        .iter()
        .zip(0_u8..)
        .map(|((octets, asn), number)| PersonaView {
            // One engine: nothing but the networks tells them apart.
            engine: Engine::Chromium,
            network: Network::of(Some(IpAddr::V4(Ipv4Addr::from(*octets))), Some(asn)),
            ..persona(number)
        })
        .collect()
}

/// The pause before a retry as spec §8.3 sets it.
fn spec_pause() -> Lognormal {
    Lognormal {
        median: 6000.0,
        p95: 20_000.0,
        min: Some(2000.0),
        max: None,
    }
}

/// The retry of a request blocked on every persona of `blocked`, in that
/// order.
fn retry_after(views: &[PersonaView], blocked: &[u8], seed: u64) -> Work {
    Work {
        exclude: blocked
            .iter()
            .map(|number| id(u128::from(*number)))
            .collect(),
        avoid: blocked
            .iter()
            .map(|number| views[usize::from(*number)].network.clone())
            .collect(),
        retry_pause: Some(RetryPause {
            pause: spec_pause(),
            seed: Seed::from_u64(seed),
        }),
        ..sync("pool1.test")
    }
}

/// F600: a pause, or a spacing of visits, drawn past the last moment there
/// is ends there, and the planner goes on with other work.
#[test]
fn a_wait_drawn_past_the_end_of_time_stops_no_planning() {
    let endless = Lognormal {
        median: 1e30,
        p95: 1e31,
        min: None,
        max: None,
    };
    let views = personas(3);
    let mut sim = Sim::new(views.clone());
    let mut retry = retry_after(&views, &[0], 1);
    retry.retry_pause = Some(RetryPause {
        pause: endless,
        seed: Seed::from_u64(1),
    });
    sim.submit(retry);
    let other = sim.submit(sync("example.net"));
    sim.settle();
    let left: Vec<Ticket> = sim.log.iter().map(|(_, dispatch)| dispatch.work).collect();
    assert_eq!(left, [other]);

    let mut planner = Planner::new(
        PlannerRules {
            visit_start_spacing: endless,
            ..rules()
        },
        Seed::from_u64(1),
    );
    planner.set_personas(personas(1));
    planner.submit(sync("example.org"), noon());
    let decisions = planner.plan(noon(), &facts_for(&["example.org"]));
    assert_eq!(dispatched(&decisions).len(), 1);
}

/// Who takes the retry of a request blocked on every persona of `blocked`,
/// and when it leaves.
fn retried_after(views: &[PersonaView], blocked: &[u8], seed: u64) -> (PersonaId, Timestamp) {
    let mut sim = Sim::new(views.to_vec());
    sim.submit(retry_after(views, blocked, seed));
    sim.run_until(noon() + secs(120));
    let [(at, dispatch)] = sim.log.as_slice() else {
        panic!("one retry, not {:?}", sim.log);
    };
    (dispatch.persona, *at)
}

/// The moment the pause of `seed` ends for persona `number` of `views`.
fn own_pause_end(views: &[PersonaView], number: usize, seed: u64) -> Timestamp {
    let own = crate::schedule::retry::retry_pause(
        &spec_pause(),
        pacing_factor(&views[number].seed),
        &Seed::from_u64(seed),
    );
    noon() + SignedDuration::try_from(own).unwrap()
}

#[test]
fn after_a_block_the_retry_leaves_from_another_subnet_and_another_system_whoever_is_ready_first() {
    // F168 (pool-01): each persona's pause before the retry is its own, at
    // its own pace, so the first one ready used to be taken whatever its
    // address: the blocked persona's /24, or its autonomous system while
    // personas of others were waiting.
    let views = five_exits();
    let network = |number: u8| &views[usize::from(number)].network;
    let mut takers = BTreeSet::new();
    for blocked in 0..5_u8 {
        for seed in 0..12 {
            let (taker, at) = retried_after(&views, &[blocked], seed);
            let taker = views.iter().position(|view| view.id == taker).unwrap();
            assert_eq!(
                at,
                own_pause_end(&views, taker, seed),
                "{blocked} -> {taker}"
            );
            let taker = u8::try_from(taker).unwrap();
            takers.insert((blocked, taker));
            assert!(
                !network(blocked).shares_subnet(network(taker)),
                "{blocked} -> {taker}: the same /24"
            );
            // Every persona has another /24 and another autonomous system
            // than its own among the others: the -2 keeps its own out.
            assert!(
                !network(blocked).shares_asn(network(taker)),
                "{blocked} -> {taker}: the same ASN"
            );
        }
    }
    // Blocked on persona 2 (AS64502), the rest share AS64501 but persona
    // 4 (AS64503), which shares its /24: so persona 4 is out, and of the
    // three in AS64501 none is better than another.
    let after_two: BTreeSet<u8> = takers
        .iter()
        .filter(|(blocked, _)| *blocked == 2)
        .map(|(_, taker)| *taker)
        .collect();
    assert!(!after_two.contains(&4), "{after_two:?}");
    // Blocked on persona 0: personas 2 and 4 tie, and the draw gives each
    // its turn.
    let after_zero: BTreeSet<u8> = takers
        .iter()
        .filter(|(blocked, _)| *blocked == 0)
        .map(|(_, taker)| *taker)
        .collect();
    assert_eq!(after_zero, BTreeSet::from([2, 4]));
}

#[test]
fn the_third_attempt_avoids_both_blocks_and_takes_the_systems_penalty_only_when_nothing_else_is_left()
 {
    let views = five_exits();
    // Blocked on 0 (203.0.113/24, AS64501) and on 2 (198.51.100/24,
    // AS64502): 1 and 4 are in their /24s, 3 is in the first one's system
    // only. Nobody better is left: 3 takes it.
    for seed in 0..6 {
        assert_eq!(retried_after(&views, &[0, 2], seed).0, id(3));
    }
    // Blocked on 3 (192.0.2/24, AS64501) and on 4 (198.51.100/24,
    // AS64503): 2 is in the second one's /24, 0 and 1 in the first one's
    // system; one of them, never the neighbour.
    for seed in 0..6 {
        let taker = retried_after(&views, &[3, 4], seed).0;
        assert!(taker == id(0) || taker == id(1), "{taker:?}");
    }
}

#[test]
fn the_neighbour_of_a_blocked_persona_is_taken_when_no_other_could_start_by_the_end_of_its_pause() {
    let views = five_exits();
    // Blocked on 0; 2, 3 and 4 cool on the site for hours: none of them
    // is waited for, and 1, the neighbour, takes the retry at its pause.
    let mut sim = Sim::new(views.clone());
    for number in [2, 3, 4] {
        sim.state(id(number), "pool1.test").cooldown_until =
            Some(noon() + SignedDuration::from_hours(3));
    }
    sim.submit(retry_after(&views, &[0], 3));
    sim.run_until(noon() + secs(60));
    let [(at, dispatch)] = sim.log.as_slice() else {
        panic!("one retry, not {:?}", sim.log);
    };
    assert_eq!(dispatch.persona, id(1));
    assert_eq!(*at, own_pause_end(&views, 1, 3));

    // One that is making an attempt is not waited for either: the
    // neighbour takes it at its pause.
    let three = views[..3].to_vec();
    let mut busy = Sim::new(three.clone());
    busy.takes = Box::new(|_| secs(600));
    busy.submit(Work {
        pin: Some(id(2)),
        ..sync("elsewhere.test")
    });
    busy.settle();
    assert_eq!(busy.log.len(), 1);
    busy.submit(retry_after(&three, &[0], 3));
    busy.run_until(noon() + secs(60));
    assert_eq!(busy.log.len(), 2, "{:?}", busy.log);
    assert_eq!(busy.log[1].1.persona, id(1));
}

#[test]
fn a_visitor_in_the_subnet_of_a_blocked_persona_does_not_take_the_retry_while_another_can() {
    // Personas 0 and 1 share a /24; 1 visits the site. A request blocked on
    // 0 is retried by 2, from another /24, not by the visitor.
    let views = five_exits();
    let three = vec![views[0].clone(), views[1].clone(), views[3].clone()];
    let mut sim = Sim::new(three.clone());
    sim.submit(Work {
        pin: Some(id(1)),
        ..sync("pool1.test")
    });
    sim.run_until(noon() + secs(1));
    assert_eq!(sim.planner.visitors("pool1.test", sim.now), 1);
    let retry = sim.submit(Work {
        retry_pause: None,
        ..retry_after(&three, &[0], 5)
    });
    sim.run_until(noon() + secs(60));
    let taken = sim
        .log
        .iter()
        .find(|(_, dispatch)| dispatch.work == retry)
        .map(|(_, dispatch)| dispatch.persona);
    assert_eq!(taken, Some(id(3)), "{:?}", sim.log);
}

/// F587: a persona that is kept from a site holds no seat there: another
/// reads on at once, not when the visit would have run out.
#[test]
fn a_visitor_that_may_not_come_back_leaves_its_seat() {
    type Bar = fn(&mut Sim, PersonaId);
    let bars: [Bar; 3] = [
        // It has read its day's pages.
        |sim, who| {
            let today = place::local_day(sim.now, "Europe/Berlin");
            let state = sim.state(who, "example.org");
            state.requests_today = one_seat().daily_cap_per_persona_per_domain;
            state.counter_day = Some(today);
        },
        // It was turned away there, on a later page of a flow.
        |sim, who| {
            let until = sim.now + SignedDuration::from_hours(2);
            sim.state(who, "example.org").cooldown_until = Some(until);
        },
        // Its fetch was redirected to a site that turned it away.
        |sim, who| {
            let until = sim.now + SignedDuration::from_hours(2);
            sim.state(who, "wall.example").cooldown_until = Some(until);
            let run = sim.planner.domains.get_mut("example.org").unwrap();
            run.redirected_to("wall.example", sim.now);
        },
    ];
    for (number, bar) in bars.into_iter().enumerate() {
        let mut sim = Sim::new(personas(2));
        let page = Work {
            pacing: one_seat(),
            ..work("example.org")
        };
        sim.submit(page.clone());
        sim.run_until(noon() + secs(30));
        let first = sim.log[0].1.persona;
        bar(&mut sim, first);
        sim.submit(page);
        sim.run_until(noon() + secs(90));
        let who: Vec<PersonaId> = sim.log.iter().map(|(_, one)| one.persona).collect();
        assert_eq!(who.len(), 2, "way {number}");
        assert_ne!(who[1], first, "way {number}");
    }
}

/// `brisk` with one seat: `domain_concurrency: 1`.
fn one_seat() -> PacingProfile {
    PacingProfile {
        domain_concurrency: 1,
        ..brisk()
    }
}

#[test]
fn a_flows_later_site_keeps_its_seats_while_another_persona_visits_it() {
    // F188 (left-01): persona 0 (chromium) visits dc1.test, whose pacing
    // has one seat; its page is over, its visit is not. A flow that only
    // firefox may take (persona 1) begins on dc2.test and goes on to
    // dc1.test: it waits for the visit to end, as a page of dc1.test does.
    let mut sim = Sim::new(personas(2));
    sim.submit(Work {
        pin: Some(id(0)),
        pacing: one_seat(),
        ..sync("dc1.test")
    });
    sim.run_until(noon() + secs(5));
    assert_eq!(sim.log.len(), 1);
    assert_eq!(sim.planner.visitors("dc1.test", sim.now), 1);

    let flow = sim.submit(Work {
        engines: vec![Engine::Firefox],
        legs: vec![Leg {
            pacing: one_seat(),
            ..leg("dc1.test")
        }],
        ..work("dc2.test")
    });
    let page = sim.submit(Work {
        engines: vec![Engine::Firefox],
        pacing: one_seat(),
        ..work("dc1.test")
    });
    sim.run_until(noon() + secs(60));
    assert_eq!(
        sim.log.len(),
        1,
        "a second address at dc1.test: {:?}",
        sim.log
    );
    // The planner looks again when the visit is over: ten minutes after
    // its last page began.
    let over = noon() + SignedDuration::from_mins(10);
    assert!(
        sim.planner
            .wake_at()
            .is_some_and(|wake| wake <= over + secs(1)),
        "{:?}",
        sim.planner.wake_at()
    );
    sim.run_until(over + secs(30));
    let left: Vec<_> = sim
        .log
        .iter()
        .filter(|(_, dispatch)| dispatch.work == flow || dispatch.work == page)
        .collect();
    assert_eq!(left.len(), 2, "{:?}", sim.log);
    assert!(
        left.iter()
            .all(|(at, dispatch)| *at >= over && dispatch.persona == id(1)),
        "{left:?}"
    );
}

#[test]
fn a_flow_whose_later_site_has_no_seat_is_given_to_its_visitor() {
    // Two chromium personas: 0 visits dc1.test (one seat). A flow from
    // dc2.test to dc1.test goes to persona 0, after its gap there, not to
    // persona 2 at once.
    let mut sim = Sim::new(vec![persona(0), persona(2)]);
    sim.submit(Work {
        pin: Some(id(0)),
        pacing: one_seat(),
        ..sync("dc1.test")
    });
    sim.settle();
    let first = sim.log[0].1.clone();
    sim.run_until(noon() + secs(1));
    sim.submit(Work {
        legs: vec![Leg {
            pacing: one_seat(),
            ..leg("dc1.test")
        }],
        ..work("dc2.test")
    });
    sim.run_until(noon() + secs(30));
    assert_eq!(sim.log.len(), 2, "{:?}", sim.log);
    let (at, flow) = &sim.log[1];
    assert_eq!(flow.persona, id(0));
    assert!(*at >= first.next_slot, "{at} before {}", first.next_slot);

    // A synchronous flow goes past the seat only for a visitor's break
    // that does not end within the visitor wait, as a page of the site.
    let mut on_break = Sim::new(vec![persona(0), persona(2)]);
    let long_break = PacingProfile {
        burst_pages: IntRange { min: 1, max: 1 },
        burst_break_ms: Distribution::Uniform(Uniform {
            min: 600_000.0,
            max: 600_000.0,
        }),
        ..one_seat()
    };
    on_break.submit(Work {
        pin: Some(id(0)),
        pacing: long_break,
        ..sync("dc1.test")
    });
    on_break.run_until(noon() + secs(5));
    on_break.submit(Work {
        pin: Some(id(2)),
        legs: vec![Leg {
            pacing: long_break,
            ..leg("dc1.test")
        }],
        ..sync("dc2.test")
    });
    on_break.run_until(noon() + secs(10));
    assert_eq!(on_break.log.len(), 2, "{:?}", on_break.log);
    assert_eq!(on_break.log[1].1.persona, id(2));
    // A job does not: it waits for the visitor.
    let mut job = Sim::new(vec![persona(0), persona(2)]);
    job.submit(Work {
        pin: Some(id(0)),
        pacing: long_break,
        ..sync("dc1.test")
    });
    job.run_until(noon() + secs(5));
    job.submit(Work {
        pin: Some(id(2)),
        legs: vec![Leg {
            pacing: long_break,
            ..leg("dc1.test")
        }],
        ..work("dc2.test")
    });
    job.run_until(noon() + secs(10));
    assert_eq!(job.log.len(), 1, "{:?}", job.log);
}

// --- Round D: what waits says why, and whose site said what ---------------

#[test]
fn a_job_nobody_could_start_within_its_patience_is_told_when_instead_of_waiting() {
    // F130 (sched-08): every persona that may read the site has read its
    // one page of the day there and is still visiting it, so the site has
    // no room for another visit. The page waited in the queue for those
    // visits to end, `running` with nothing said, though nobody could read
    // it before midnight in the personas' zone.
    let capped = PacingProfile {
        daily_cap_per_persona_per_domain: 1,
        domain_concurrency: 2,
        ..brisk()
    };
    let mut sim = Sim::new(personas(2));
    sim.takes = Box::new(|_| secs(1));
    for _ in 0..2 {
        sim.submit(Work {
            pacing: capped,
            ..work("capped.test")
        });
    }
    sim.run_until(noon() + secs(30));
    assert_eq!(sim.log.len(), 2, "{:?}", sim.log);
    assert_eq!(sim.refused, []);

    let patient = Work {
        pacing: capped,
        give_up_at: Some(sim.now + SignedDuration::from_mins(5)),
        ..work("capped.test")
    };
    let waiting = sim.submit(patient.clone());
    sim.settle();
    let midnight = place::next_local_midnight(sim.now, "Europe/Berlin");
    assert_eq!(
        sim.refused,
        [(sim.now, waiting, Refusal::NoPersona, Some(midnight))]
    );
    assert_eq!(sim.log.len(), 2);

    // A wait within the patience is waited out in the queue, as before:
    // the cooling of the only other persona ends in two minutes.
    let mut sim = Sim::new(personas(1));
    let back = noon() + SignedDuration::from_mins(2);
    sim.state(id(0), "cool.test").cooldown_until = Some(back);
    sim.submit(Work {
        give_up_at: Some(noon() + SignedDuration::from_mins(5)),
        ..work("cool.test")
    });
    sim.settle();
    assert_eq!(sim.refused, []);
    assert_eq!(sim.planner.wake_at(), Some(back));
    // One that cools for an hour is not waited for by a job of five
    // minutes' patience: it is told when.
    let mut sim = Sim::new(personas(1));
    let back = noon() + SignedDuration::from_hours(1);
    sim.state(id(0), "cool.test").cooldown_until = Some(back);
    let hurried = sim.submit(Work {
        give_up_at: Some(noon() + SignedDuration::from_mins(5)),
        ..work("cool.test")
    });
    sim.settle();
    assert_eq!(
        sim.refused,
        [(noon(), hurried, Refusal::NoPersona, Some(back))]
    );
}

#[test]
fn work_nobody_is_ready_for_looks_again_when_the_first_backoff_ends() {
    // F156: a job paused for the pool's return was looked at every minute
    // while a proxy's backoff can last an hour.
    let unready = |ready_at: [Option<Timestamp>; 2]| {
        let mut views = personas(2);
        for (view, at) in views.iter_mut().zip(ready_at) {
            view.ready = false;
            view.ready_at = at;
        }
        views
    };
    let refused_at = |views: Vec<PersonaView>| {
        let mut sim = Sim::new(views);
        let job = sim.submit(work("example.org"));
        sim.settle();
        assert_eq!(sim.refused.len(), 1, "{:?}", sim.refused);
        assert_eq!(sim.refused[0].1, job);
        assert_eq!(sim.refused[0].2, Refusal::NoPersona);
        sim.refused[0].3
    };
    let forty = noon() + SignedDuration::from_mins(40);
    let twenty = noon() + SignedDuration::from_mins(20);
    // Both backoffs known: the first that ends.
    assert_eq!(
        refused_at(unready([Some(forty), Some(twenty)])),
        Some(twenty)
    );
    // One nobody knows the end of (a warm-up): a minute on, as before.
    assert_eq!(
        refused_at(unready([Some(forty), None])),
        Some(noon() + SignedDuration::from_mins(1))
    );
    // A backoff that is over waits for its probe: a minute on.
    assert_eq!(
        refused_at(unready([Some(noon() - secs(5)), Some(forty)])),
        Some(noon() + SignedDuration::from_mins(1))
    );
    // One that ends sooner than a minute is looked at then.
    assert_eq!(
        refused_at(unready([Some(noon() + secs(20)), Some(forty)])),
        Some(noon() + secs(20))
    );
}

#[test]
fn a_flows_later_site_is_booked_its_own_server_errors() {
    // F162: the server errors and the timeouts a flow met on a later site
    // were booked to its first domain: the later site's own pause never
    // saw them, and the first site was paused for what it did not do.
    let mut planner = Planner::new(rules(), Seed::from_u64(5));
    planner.set_personas(personas(6));
    let facts = facts_for(&["first.test", "later.test"]);
    let mut now = noon();
    for _ in 0..3 {
        planner.submit(flow_to("first.test", "later.test"), now);
        let decisions = planner.plan(now, &facts);
        let grant = dispatched(&decisions)
            .first()
            .map(|dispatch| dispatch.grant)
            .unwrap();
        now += secs(1);
        assert!(planner.complete_on(
            grant,
            now,
            Completion::of(Courtesy::ServerError),
            Some("later.test"),
        ));
        // Reported once.
        assert!(!planner.complete_on(
            grant,
            now,
            Completion::of(Courtesy::ServerError),
            Some("later.test"),
        ));
        now += secs(10);
    }
    assert!(planner.server_error_pause("later.test", now).is_some());
    assert_eq!(planner.server_error_pause("first.test", now), None);

    // The first site's own pages go on; a flow to the later site waits for
    // the end of its pause.
    let own = planner.submit(work("first.test"), now);
    let onward = planner.submit(flow_to("first.test", "later.test"), now);
    let decisions = planner.plan(now, &facts);
    let left: Vec<Ticket> = dispatched(&decisions)
        .iter()
        .map(|dispatch| dispatch.work)
        .collect();
    assert!(left.contains(&own), "{decisions:?}");
    assert!(!left.contains(&onward), "{decisions:?}");

    // What an attempt says of its own domain stays the domain's.
    let mut planner = Planner::new(rules(), Seed::from_u64(5));
    planner.set_personas(personas(6));
    let mut now = noon();
    for _ in 0..3 {
        planner.submit(work("first.test"), now);
        let decisions = planner.plan(now, &facts);
        let grant = dispatched(&decisions)[0].grant;
        now += secs(1);
        assert!(planner.complete(grant, now, Completion::of(Courtesy::ServerError)));
        now += secs(10);
    }
    assert!(planner.server_error_pause("first.test", now).is_some());
}

/// The persona of the one page of `domain` that `planner` lets go at `now`,
/// and its grant.
fn one_page(
    planner: &mut Planner,
    facts: &HashMap<String, DomainFacts>,
    domain: &str,
    now: Timestamp,
) -> Option<(PersonaId, super::GrantId)> {
    planner.submit(work(domain), now);
    let decisions = planner.plan(now, facts);
    dispatched(&decisions)
        .first()
        .map(|dispatch| (dispatch.persona, dispatch.grant))
}

#[test]
fn a_persona_cooled_where_a_fetch_was_redirected_is_held_from_the_site_that_redirects() {
    // F219: a fetch of the shop redirected to another site's wall is booked
    // to that site (F187), whose cooldown then holds the persona there; the
    // planner read only the shop's own facts, so the shop's next page went
    // to the same persona, its visitor, and into the same wall.
    let mut planner = Planner::new(rules(), Seed::from_u64(5));
    planner.set_personas(personas(2));
    let mut facts = facts_for(&["shop.test", "wall.test"]);
    let mut now = noon();
    let (walled, grant) = one_page(&mut planner, &facts, "shop.test", now).unwrap();
    now += secs(5);
    assert!(planner.complete_on(
        grant,
        now,
        Completion {
            courtesy: Courtesy::Answered,
            blocked: true,
            proxy_failed: false,
        },
        Some("wall.test"),
    ));
    // The wall's verdict is stored as the persona's cooldown on its site.
    let cooled_until = now + SignedDuration::from_hours(6);
    facts
        .get_mut("wall.test")
        .unwrap()
        .states
        .entry(walled)
        .or_insert_with(|| PersonaDomainState::new(walled, "wall.test"))
        .cooldown_until = Some(cooled_until);

    // The shop's next page: the planner asks for the wall's facts too, and
    // another persona reads it.
    now += SignedDuration::from_mins(2);
    planner.submit(work("shop.test"), now);
    assert!(planner.domains_waiting().contains(&"wall.test".to_owned()));
    let decisions = planner.plan(now, &facts);
    let left = dispatched(&decisions);
    assert_eq!(left.len(), 1, "{decisions:?}");
    assert_ne!(left[0].persona, walled);

    // Alone, the persona is waited for until its cooldown there ends.
    let mut alone = Planner::new(rules(), Seed::from_u64(5));
    alone.set_personas(personas(1));
    let mut facts = facts_for(&["shop.test", "wall.test"]);
    let mut now = noon();
    let (walled, grant) = one_page(&mut alone, &facts, "shop.test", now).unwrap();
    now += secs(5);
    assert!(alone.complete_on(
        grant,
        now,
        Completion::of(Courtesy::Answered),
        Some("wall.test")
    ));
    facts
        .get_mut("wall.test")
        .unwrap()
        .states
        .entry(walled)
        .or_insert_with(|| PersonaDomainState::new(walled, "wall.test"))
        .cooldown_until = Some(now + SignedDuration::from_hours(1));
    now += SignedDuration::from_mins(2);
    assert_eq!(one_page(&mut alone, &facts, "shop.test", now), None);
    assert!(
        alone
            .wake_at()
            .is_some_and(|wake| wake >= noon() + secs(5) + SignedDuration::from_hours(1)),
        "{:?}",
        alone.wake_at()
    );

    // A site the shop never redirected to holds nobody from it, and what
    // was redirected a day ago and more is forgotten.
    let mut fresh = Planner::new(rules(), Seed::from_u64(5));
    fresh.set_personas(personas(1));
    let mut facts = facts_for(&["shop.test", "wall.test"]);
    facts.get_mut("wall.test").unwrap().states.insert(id(0), {
        let mut state = PersonaDomainState::new(id(0), "wall.test");
        state.cooldown_until = Some(noon() + SignedDuration::from_hours(3 * 24));
        state
    });
    let (_, grant) = one_page(&mut fresh, &facts, "shop.test", noon()).unwrap();
    assert!(fresh.complete_on(
        grant,
        noon() + secs(5),
        Completion::of(Courtesy::Answered),
        None
    ));
    let later = noon() + SignedDuration::from_hours(2);
    let (_, grant) = one_page(&mut fresh, &facts, "shop.test", later).unwrap();
    assert!(fresh.complete_on(
        grant,
        later + secs(5),
        Completion::of(Courtesy::Answered),
        Some("wall.test"),
    ));
    let after_a_day = later + SignedDuration::from_hours(24) + SignedDuration::from_mins(1);
    assert!(one_page(&mut fresh, &facts, "shop.test", after_a_day).is_some());
}

#[test]
fn a_job_that_may_not_have_the_domains_one_visitor_waits_for_its_visit_to_end() {
    // QA round three, lock-01: a job's retry leaves out the persona whose
    // attempt failed, and that persona is still the domain's one visitor
    // under `domain_concurrency: 1`. Nobody it may have is visiting and
    // there is no room for another: it waits for the visit to end and is
    // looked at again then. Before, nothing planned it again and the page
    // waited for good, `running` with nothing in flight.
    let one = PacingProfile {
        domain_concurrency: 1,
        ..brisk()
    };
    let mut sim = Sim::new(personas(2));
    sim.takes = Box::new(|_| millis(400));
    sim.submit(Work {
        pacing: one,
        ..work("example.org")
    });
    sim.settle();
    sim.run_until(noon() + secs(2));
    assert_eq!(sim.log.len(), 1);
    let visitor = sim.log[0].1.persona;
    let retry = sim.submit(Work {
        pacing: one,
        exclude: vec![visitor],
        ..work("example.org")
    });
    sim.run_until(noon() + SignedDuration::from_mins(30));
    assert_eq!(
        sim.log.len(),
        2,
        "the retry never left: {:?}",
        sim.planner.wake_at()
    );
    let (left_at, dispatch) = &sim.log[1];
    assert_eq!(dispatch.work, retry);
    assert_ne!(dispatch.persona, visitor);
    // When the visit was over: `visit_idle` after its page started.
    assert!(
        *left_at >= noon() + SignedDuration::from_mins(10),
        "{left_at}"
    );
    assert!(
        *left_at <= noon() + SignedDuration::from_mins(11),
        "{left_at}"
    );

    // With a patience shorter than that, it is told the moment instead.
    let mut sim = Sim::new(personas(2));
    sim.takes = Box::new(|_| millis(400));
    sim.submit(Work {
        pacing: one,
        ..work("example.org")
    });
    sim.settle();
    sim.run_until(noon() + secs(2));
    let visitor = sim.log[0].1.persona;
    let patient = sim.submit(Work {
        pacing: one,
        exclude: vec![visitor],
        give_up_at: Some(noon() + SignedDuration::from_mins(5)),
        ..work("example.org")
    });
    sim.settle();
    assert_eq!(sim.refused.len(), 1, "{:?}", sim.refused);
    assert_eq!(sim.refused[0].1, patient);
    assert_eq!(sim.refused[0].2, Refusal::NoPersona);
    assert!(
        sim.refused[0]
            .3
            .is_some_and(|at| at >= noon() + SignedDuration::from_mins(10))
    );
}

#[test]
fn the_redirect_hold_spares_the_scout_and_ends_a_day_after_the_last_redirect() {
    // #73's review of F219: a persona cooling for three days on the wall a
    // fetch of the shop was redirected to was held from the shop for all
    // three, though the redirect is remembered for a day; and the shop's
    // scout, the same persona, could not ask for its sitemap meanwhile.
    let mut planner = Planner::new(rules(), Seed::from_u64(5));
    planner.set_personas(personas(1));
    let mut facts = facts_for(&["shop.test", "wall.test"]);
    let mut now = noon();
    let (walled, grant) = one_page(&mut planner, &facts, "shop.test", now).unwrap();
    now += secs(5);
    let redirected = now;
    assert!(planner.complete_on(
        grant,
        now,
        Completion::of(Courtesy::Answered),
        Some("wall.test")
    ));
    facts
        .get_mut("wall.test")
        .unwrap()
        .states
        .entry(walled)
        .or_insert_with(|| PersonaDomainState::new(walled, "wall.test"))
        .cooldown_until = Some(now + SignedDuration::from_hours(3 * 24));

    // The scout asks for the shop's sitemap now.
    now += SignedDuration::from_mins(2);
    planner.submit(
        Work {
            pin: Some(walled),
            scout: true,
            ..sync("shop.test")
        },
        now,
    );
    let decisions = planner.plan(now, &facts);
    let asked = dispatched(&decisions);
    assert_eq!(asked.len(), 1, "{decisions:?}");
    assert_eq!(asked[0].persona, walled);
    assert!(planner.complete(
        asked[0].grant,
        now + secs(1),
        Completion::of(Courtesy::Answered)
    ));

    // A page of the shop waits for the redirect to be forgotten, a day
    // after it, not for the cooldown's end.
    now += SignedDuration::from_mins(2);
    assert_eq!(one_page(&mut planner, &facts, "shop.test", now), None);
    let forgotten = redirected + SignedDuration::from_hours(24);
    assert!(
        planner
            .wake_at()
            .is_some_and(|wake| wake > now && wake <= forgotten),
        "{:?}",
        planner.wake_at()
    );
    let decisions = planner.plan(forgotten, &facts);
    assert_eq!(dispatched(&decisions).len(), 1, "{decisions:?}");
}

/// F688: the longest settings there are take no date out of the range a
/// timestamp has, neither the wait after a page nor the end of a visit.
#[test]
fn the_longest_waits_leave_the_dates_in_their_range() {
    let endless = Distribution::Uniform(Uniform {
        min: 1e18,
        max: 1e18,
    });
    let longest = crate::duration::HumanDuration::MAX.get();
    let sim_with = |gap_ms, rest_ms| {
        let mut sim = Sim::new(personas(3));
        let mut planner = Planner::new(
            PlannerRules {
                visitor_wait: longest,
                visit_idle: longest,
                ..rules()
            },
            Seed::from_u64(99),
        );
        planner.set_personas(personas(3));
        sim.planner = planner;
        for _ in 0..4 {
            sim.submit(Work {
                pacing: PacingProfile {
                    gap_ms,
                    burst_pages: IntRange { min: 1, max: 1 },
                    burst_break_ms: gap_ms,
                    rest_ms,
                    domain_concurrency: 1,
                    ..bare()
                },
                ..work("example.org")
            });
        }
        sim.run_until(noon() + SignedDuration::from_hours(2));
        sim
    };
    // The wait from the start of a page, then the rest after its end.
    for (gap, rest) in [(endless, None), (brisk().gap_ms, Some(endless))] {
        let sim = sim_with(gap, rest);
        assert!(!sim.ended.is_empty(), "no page was read");
        assert!(sim.ended.len() < 4, "nobody waited");
    }
}
