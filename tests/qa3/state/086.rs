// try: a job's page that a cooling persona and one whose proxy is coming back may read: which moment is it told?
// crate: kage-core
// limit: 5m
//! The planner alone, under a clock that is only a number. Persona A may not
//! read the site for a while (it cools there, has read its day, or sleeps),
//! persona B is not ready and it is known, or not, when it will be. Every case
//! is planned once as a job's page (five minutes of patience) and once as a
//! synchronous fetch (a wall of 180 s), printed in one table, and checked. The
//! numbers in front of the checks:
//!
//! 1. B is back within the job's patience: the page is not told to stay away
//!    past B's return.
//! 2. B is back later than that, and before A is let back: B's return is named.
//! 3. A is let back first: A's moment is named.
//! 4. Nobody knows when B is back: the page is looked at again soon.
//! 5. The same where A is at its daily cap, or asleep, instead of cooling.
//! 6. Only B exists: its return is named, a minute on when unknown.
//! 7. Only A exists: A's moment is named.
//! 8. A synchronous fetch is waited for, or refused with the first moment
//!    somebody may read.
//! 9. At B's return the same page leaves, on B.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout,
    missing_docs
)]

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

use jiff::{SignedDuration, Timestamp, civil};
use kage_core::domain::{Engine, PersonaDomainState, Render};
use kage_core::ids::PersonaId;
use kage_core::pacing::{Lognormal, PacingProfile, PacingProfiles};
use kage_core::persona::place;
use kage_core::policy::ActiveHoursMode;
use kage_core::schedule::day::{self, DayRules};
use kage_core::schedule::planner::{
    Decision, DomainFacts, PersonaView, Planner, PlannerRules, Refusal, UNREADY_RECHECK, Visitors,
    Work,
};
use kage_core::schedule::politeness::ServerErrorRules;
use kage_core::schedule::queue::Priority;
use kage_core::schedule::selection::Network;
use kage_core::seed::Seed;
use uuid::Uuid;

const SITE: &str = "shop.test";
const BERLIN: &str = "Europe/Berlin";
/// Where B lives when A is to sleep while B is up.
const NEW_YORK: &str = "America/New_York";
const PATIENCE: SignedDuration = SignedDuration::from_mins(5);
const WALL: SignedDuration = SignedDuration::from_secs(180);
const SEED: u64 = 86;

const SHIPPED: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../policies/pacing-profiles.yaml"
));

/// Why persona A may not read now.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Kept {
    Cooling,
    Capped,
    Asleep,
    /// There is no A.
    Absent,
}

/// When persona B is back.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Back {
    In(SignedDuration),
    Unknown,
    /// There is no B.
    Absent,
}

/// What one look of the planner came to.
#[derive(Debug, Clone, PartialEq)]
enum Answer {
    Waits,
    Refused(Refusal, Option<Timestamp>),
    Leaves(PersonaId),
    Other(String),
}

/// What the texts ask of an answer.
#[derive(Debug, Clone, Copy)]
enum Wanted {
    /// The page waits in the scheduler.
    Waits,
    /// It waits, or is told a moment no later than this one.
    Soon(Timestamp),
    /// It is refused `no_persona` with exactly this moment.
    Told(Timestamp),
}

impl Wanted {
    fn holds(self, answer: &Answer) -> bool {
        match (self, answer) {
            (Self::Waits | Self::Soon(_), Answer::Waits) => true,
            (Self::Soon(latest), Answer::Refused(Refusal::NoPersona, Some(at))) => *at <= latest,
            (Self::Told(moment), Answer::Refused(Refusal::NoPersona, Some(at))) => *at == moment,
            _ => false,
        }
    }

    fn said(self, now: Timestamp) -> String {
        match self {
            Self::Waits => "waits".to_owned(),
            Self::Soon(latest) => format!("waits, or told at most {}", off(latest, now)),
            Self::Told(moment) => format!("told {moment} ({})", off(moment, now)),
        }
    }
}

fn off(at: Timestamp, now: Timestamp) -> String {
    let seconds = at.duration_since(now).as_secs();
    format!(
        "+{}h{:02}m{:02}s",
        seconds / 3600,
        seconds % 3600 / 60,
        seconds % 60
    )
}

fn said(answer: &Answer, now: Timestamp) -> String {
    match answer {
        Answer::Waits => "waits".to_owned(),
        Answer::Refused(reason, Some(at)) => format!("refused {reason}, {at} ({})", off(*at, now)),
        Answer::Refused(reason, None) => format!("refused {reason}, no moment"),
        Answer::Leaves(persona) if *persona == id(0) => "leaves on A".to_owned(),
        Answer::Leaves(persona) if *persona == id(1) => "leaves on B".to_owned(),
        Answer::Leaves(persona) => format!("leaves on {persona:?}"),
        Answer::Other(other) => other.clone(),
    }
}

fn noon() -> Timestamp {
    "2026-07-14T10:00:00Z".parse().unwrap()
}

/// 03:00 in Berlin, 21:00 of the day before in New York.
fn night() -> Timestamp {
    "2026-07-14T01:00:00Z".parse().unwrap()
}

fn human() -> PacingProfile {
    *PacingProfiles::from_yaml(SHIPPED)
        .unwrap()
        .require("human")
        .unwrap()
}

fn day_rules() -> DayRules {
    let time = |hour, minute| civil::time(hour, minute, 0, 0);
    DayRules::new(
        (time(6, 30), time(8, 30)),
        (time(22, 30), time(0, 30)),
        Duration::from_mins(20),
    )
}

fn rules() -> PlannerRules {
    PlannerRules {
        max_browser_sessions: 6,
        max_http_inflight: 20,
        max_per_engine: 3,
        visitor_wait: Duration::from_secs(5),
        visit_idle: Duration::from_mins(10),
        visit_start_spacing: Lognormal {
            median: 700.0,
            p95: 2500.0,
            min: Some(150.0),
            max: None,
        },
        day: day_rules(),
        server_errors: ServerErrorRules {
            after: 3,
            pause: Duration::from_secs(30),
            max_pause: Duration::from_mins(10),
        },
        breaker_max_pause: Duration::from_hours(6),
        breaker_trial_timeout: Duration::from_mins(10),
    }
}

/// A is number 0, B number 1.
fn id(number: u8) -> PersonaId {
    PersonaId::from_uuid(Uuid::from_u128(u128::from(number) + 1))
}

fn persona(number: u8, timezone: &str) -> PersonaView {
    PersonaView {
        id: id(number),
        seed: Seed::from_u64(u64::from(number)),
        engine: if number == 0 {
            Engine::Chromium
        } else {
            Engine::Firefox
        },
        country: "DE".parse().ok(),
        timezone: timezone.to_owned(),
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

#[derive(Debug, Clone, Copy)]
struct Case {
    kept: Kept,
    back: Back,
    /// B is the persona that has been reading the site for the job.
    visitor: bool,
}

impl Case {
    fn now(self) -> Timestamp {
        match self.kept {
            Kept::Asleep => night(),
            _ => noon(),
        }
    }

    const fn b_zone(self) -> &'static str {
        match self.kept {
            Kept::Asleep => NEW_YORK,
            _ => BERLIN,
        }
    }

    const fn hours(self) -> ActiveHoursMode {
        match self.kept {
            Kept::Asleep => ActiveHoursMode::Enforce,
            _ => ActiveHoursMode::Ignore,
        }
    }

    /// When A is let back to the site.
    fn a_free(self) -> Option<Timestamp> {
        let now = self.now();
        match self.kept {
            Kept::Cooling => Some(now + SignedDuration::from_hours(6)),
            Kept::Capped => Some(place::next_local_midnight(now, BERLIN)),
            Kept::Asleep => Some(day::next_up(
                &persona(0, BERLIN).seed,
                now,
                BERLIN,
                &day_rules(),
            )),
            Kept::Absent => None,
        }
    }

    /// When B may read, where that is known: its return, or, where the hours
    /// are enforced and it sleeps then, its morning.
    fn b_free(self) -> Option<Timestamp> {
        let Back::In(after) = self.back else {
            return None;
        };
        let back = self.now() + after;
        if self.hours() == ActiveHoursMode::Enforce {
            let b = persona(1, self.b_zone());
            Some(day::next_up(&b.seed, back, &b.timezone, &day_rules()))
        } else {
            Some(back)
        }
    }

    fn views(self, b_is_back: bool) -> Vec<PersonaView> {
        let mut views = Vec::new();
        if self.kept != Kept::Absent {
            views.push(persona(0, BERLIN));
        }
        if self.back != Back::Absent {
            let mut b = persona(1, self.b_zone());
            if !b_is_back {
                b.ready = false;
                if let Back::In(after) = self.back {
                    b.ready_at = Some(self.now() + after);
                }
            }
            views.push(b);
        }
        views
    }

    fn facts(self) -> HashMap<String, DomainFacts> {
        let now = self.now();
        let mut facts = DomainFacts::default();
        let mut state = PersonaDomainState::new(id(0), SITE);
        match self.kept {
            Kept::Cooling => state.cooldown_until = self.a_free(),
            Kept::Capped => {
                state.requests_today = human().daily_cap_per_persona_per_domain;
                state.counter_day = Some(place::local_day(now, BERLIN));
            }
            Kept::Asleep | Kept::Absent => {}
        }
        if self.kept != Kept::Absent {
            facts.states.insert(id(0), state);
        }
        HashMap::from([(SITE.to_owned(), facts)])
    }

    /// The page as a job sends it, or as a synchronous fetch does, at `at`.
    fn work(self, priority: Priority, at: Timestamp) -> Work {
        let job = priority == Priority::Job;
        Work {
            domain: SITE.to_owned(),
            priority,
            render: Render::Browser,
            pin: None,
            exclude: Vec::new(),
            avoid: Vec::new(),
            engines: Engine::ALL.to_vec(),
            countries: None,
            prefer_countries: Vec::new(),
            visitors: job.then(|| Visitors {
                known: if self.visitor { vec![id(1)] } else { Vec::new() },
                max: 1,
            }),
            pacing: human(),
            active_hours: self.hours(),
            breaker_threshold: 5,
            breaker_pause: Duration::from_mins(30),
            retry_pause: None,
            not_before: None,
            give_up_at: job.then(|| at + PATIENCE),
            wall_ends: (!job).then(|| at + WALL),
            plain: false,
            scout: false,
            legs: Vec::new(),
        }
    }

    /// The numbers of the sentences and what they ask of a job's page.
    fn wanted_of_a_job(self) -> (String, Wanted) {
        let now = self.now();
        let (a, b) = (self.a_free(), self.b_free());
        let (number, wanted) = match (self.kept, self.back) {
            (Kept::Absent, Back::Unknown) => ("6", Wanted::Told(now + UNREADY_RECHECK)),
            (Kept::Absent, _) => ("6", Wanted::Told(b.unwrap())),
            (_, Back::Absent) => ("7", Wanted::Told(a.unwrap())),
            (_, Back::Unknown) => ("4", Wanted::Soon(now + PATIENCE)),
            (_, Back::In(_)) => {
                let (a, b) = (a.unwrap(), b.unwrap());
                if b >= a {
                    ("3", Wanted::Told(a))
                } else if b <= now + PATIENCE {
                    ("1", Wanted::Soon(b))
                } else {
                    ("2", Wanted::Told(b))
                }
            }
        };
        let number = match self.kept {
            Kept::Capped | Kept::Asleep => format!("5,{number}"),
            _ => number.to_owned(),
        };
        (number, wanted)
    }

    /// What sentence 8 asks of a synchronous fetch.
    fn wanted_of_a_fetch(self) -> Wanted {
        let now = self.now();
        let (a, b) = (self.a_free(), self.b_free());
        match (self.kept, self.back) {
            // Nobody is ready at all: refused with B's return (F107).
            (Kept::Absent, Back::Unknown) => Wanted::Told(now + UNREADY_RECHECK),
            (Kept::Absent, _) => Wanted::Told(b.unwrap()),
            // A night refuses nothing.
            (Kept::Asleep, _) => Wanted::Waits,
            (_, Back::Absent) => Wanted::Told(a.unwrap()),
            (_, Back::Unknown) => Wanted::Waits,
            (_, Back::In(_)) => {
                let b = b.unwrap();
                if b <= now + WALL {
                    Wanted::Waits
                } else {
                    Wanted::Told(a.unwrap().min(b))
                }
            }
        }
    }
}

fn plan(planner: &mut Planner, at: Timestamp, facts: &HashMap<String, DomainFacts>) -> Answer {
    match planner.plan(at, facts).as_slice() {
        [] => Answer::Waits,
        [Decision::Dispatch(dispatch)] => Answer::Leaves(dispatch.persona),
        [Decision::Refuse {
            reason, retry_at, ..
        }] => Answer::Refused(*reason, *retry_at),
        other => Answer::Other(format!("{other:?}")),
    }
}

fn first_look(case: Case, priority: Priority) -> Answer {
    let now = case.now();
    let mut planner = Planner::new(rules(), Seed::from_u64(SEED));
    planner.set_personas(case.views(false));
    planner.submit(case.work(priority, now), now);
    plan(&mut planner, now, &case.facts())
}

fn check(failed: &mut Vec<String>, held: bool, what: String) {
    println!("{} {what}", if held { "PASS" } else { "FAIL" });
    if !held {
        failed.push(what);
    }
}

#[test]
fn a_job_is_told_the_first_moment_somebody_may_read_its_page() {
    println!("seed of the planner: {SEED}; of A: 0; of B: 1");
    println!("noon = {}, night = {}", noon(), night());

    let minute = Back::In(SignedDuration::from_secs(60));
    let three = Back::In(SignedDuration::from_hours(3));
    let eight = Back::In(SignedDuration::from_hours(8));
    let mut cases = Vec::new();
    for kept in [Kept::Cooling, Kept::Capped, Kept::Asleep] {
        for back in [minute, three, eight, Back::Unknown, Back::Absent] {
            cases.push(Case {
                kept,
                back,
                visitor: false,
            });
        }
    }
    for back in [minute, three, eight, Back::Unknown] {
        cases.push(Case {
            kept: Kept::Absent,
            back,
            visitor: false,
        });
    }
    // B read the job's pages so far, and its proxy is in backoff now.
    cases.push(Case {
        kept: Kept::Cooling,
        back: minute,
        visitor: true,
    });

    let mut failed = Vec::new();
    for case in &cases {
        let case = *case;
        let now = case.now();
        let name = format!(
            "A {:?}, B {}{}",
            case.kept,
            match case.back {
                Back::In(after) => format!("back in {}", off(now + after, now)),
                Back::Unknown => "back nobody knows when".to_owned(),
                Back::Absent => "absent".to_owned(),
            },
            if case.visitor {
                " (the job's visitor)"
            } else {
                ""
            }
        );
        println!(
            "\n== {name}; now {now}; A free {:?}; B free {:?}",
            case.a_free(),
            case.b_free()
        );

        let (number, wanted) = case.wanted_of_a_job();
        let answer = first_look(case, Priority::Job);
        let line = format!(
            "[{number}] job: {name}: expected {}; seen {}",
            wanted.said(now),
            said(&answer, now)
        );
        check(&mut failed, wanted.holds(&answer), line);

        let wanted = case.wanted_of_a_fetch();
        let answer = first_look(case, Priority::Sync);
        let line = format!(
            "[8] fetch: {name}: expected {}; seen {}",
            wanted.said(now),
            said(&answer, now)
        );
        check(&mut failed, wanted.holds(&answer), line);
    }

    // Control: with B ready from the start the same page leaves at once.
    println!("\n== control");
    let control = Case {
        kept: Kept::Cooling,
        back: minute,
        visitor: false,
    };
    let mut planner = Planner::new(rules(), Seed::from_u64(SEED));
    planner.set_personas(control.views(true));
    planner.submit(control.work(Priority::Job, noon()), noon());
    let answer = plan(&mut planner, noon(), &control.facts());
    check(
        &mut failed,
        answer == Answer::Leaves(id(1)),
        format!(
            "[control] A cooling, B ready: expected leaves on B; seen {}",
            said(&answer, noon())
        ),
    );

    // Driven on: the clock at B's return, B ready, the same work.
    println!("\n== driven on to B's return");
    for (kept, back) in [
        (Kept::Cooling, minute),
        (Kept::Cooling, three),
        (Kept::Capped, minute),
        (Kept::Capped, three),
        (Kept::Asleep, minute),
    ] {
        let case = Case {
            kept,
            back,
            visitor: false,
        };
        let now = case.now();
        let Back::In(after) = back else { continue };
        let then = now + after;
        let facts = case.facts();
        let mut planner = Planner::new(rules(), Seed::from_u64(SEED));
        planner.set_personas(case.views(false));
        planner.submit(case.work(Priority::Job, now), now);
        let first = plan(&mut planner, now, &facts);
        let told = match &first {
            Answer::Refused(_, at) => {
                // The job asks again with a new patience.
                planner.submit(case.work(Priority::Job, then), then);
                *at
            }
            _ => None,
        };
        planner.set_personas(case.views(true));
        let answer = plan(&mut planner, then, &facts);
        check(
            &mut failed,
            answer == Answer::Leaves(id(1)),
            format!(
                "[9] A {kept:?}: first look {}; at B's return ({then}) expected leaves on B; seen {}; \
                 the moment first named was {}",
                said(&first, now),
                said(&answer, then),
                told.map_or_else(|| "none".to_owned(), |at| format!("{} after B's return", off(at.max(then), then)))
            ),
        );
    }

    assert!(
        failed.is_empty(),
        "{} of the checks did not hold:\n{}",
        failed.len(),
        failed.join("\n")
    );
}
