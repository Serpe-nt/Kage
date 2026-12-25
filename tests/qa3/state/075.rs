// try: the scheduler with a set clock, five days around both clock changes of 2027 in Vienna, New York and Lord Howe
// crate: kage-scheduler
// limit: 10m
//! One persona, one site, work waiting all the time, one page per ten
//! minutes. Six windows (Friday to Tuesday), four ways each: a job's page
//! under `prefer`, a synchronous request under `enforce`, a daily cap of
//! three with the hour not looked at, and the same cap under `prefer` for a
//! persona that is up past midnight.
//!
//! The wall clock of every instant comes from the table below (the offsets
//! and the instants of the changes), not from Kage. The persona's own times
//! of getting up and going to bed come from `day_of`, and are held against
//! the ranges of spec §11 as well. The numbers in the output are those of
//! [`SENTENCES`].
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout,
    clippy::too_many_lines,
    missing_docs
)]

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use common::{DEFAULT_DOMAINS, World, config, network, persona};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp, civil};
use kage_core::domain::Render;
use kage_core::pacing::{Distribution, IntRange, Uniform};
use kage_core::persona::place;
use kage_core::policy::ActiveHoursMode;
use kage_core::schedule::day::{DayRules, day_of};
use kage_core::schedule::planner::{Completion, Work};
use kage_core::schedule::politeness::Courtesy;
use kage_core::schedule::queue::Priority;
use kage_core::seed::Seed;
use kage_proxy::{Clock, TokioClock};
use kage_scheduler::{Backend, MemoryBackend, Refused, Scheduler, planner_rules};

const SEED: u64 = 752_027;
const SITE: &str = "news.example";
const CAP: u32 = 3;
const GAP_MS: f64 = 600_000.0;

const SENTENCES: [&str; 9] = [
    "no page leaves while the persona sleeps by its own wall clock (its day; never 00:50 to 06:10)",
    "every day it reads from its getting up (within a minute) until it goes to bed (last page at most a gap before)",
    "the first and the last page keep to one wall-clock band over the five days",
    "a daily cap of 3 is 3 pages on each local date, on the days of 23, 23.5, 24.5 and 25 hours too",
    "the first page of a date under the cap leaves at local midnight (at getting up for one in bed then)",
    "the stored count follows the local date: counter_day and requests_today",
    "retry_at, told while it sleeps or is at its cap, is when it reads next (at the cap: local midnight)",
    "retry_at names no moment at which the persona is in bed",
    "Kage's zone data turns the clocks at the instants of 2027",
];

/// Five days, Friday to Tuesday, with a change of the clocks on the Sunday.
struct Window {
    zone: &'static str,
    friday: (i16, i8, i8),
    /// The instant of the change.
    change: &'static str,
    /// Minutes ahead of UTC before and after it.
    before: i64,
    after: i64,
    /// Local midnight at the start of Friday to Wednesday.
    midnights: [&'static str; 6],
}

const WINDOWS: [Window; 6] = [
    Window {
        zone: "Europe/Vienna",
        friday: (2027, 3, 26),
        change: "2027-03-28T01:00:00Z",
        before: 60,
        after: 120,
        midnights: [
            "2027-03-25T23:00:00Z",
            "2027-03-26T23:00:00Z",
            "2027-03-27T23:00:00Z",
            "2027-03-28T22:00:00Z",
            "2027-03-29T22:00:00Z",
            "2027-03-30T22:00:00Z",
        ],
    },
    Window {
        zone: "Europe/Vienna",
        friday: (2027, 10, 29),
        change: "2027-10-31T01:00:00Z",
        before: 120,
        after: 60,
        midnights: [
            "2027-10-28T22:00:00Z",
            "2027-10-29T22:00:00Z",
            "2027-10-30T22:00:00Z",
            "2027-10-31T23:00:00Z",
            "2027-11-01T23:00:00Z",
            "2027-11-02T23:00:00Z",
        ],
    },
    Window {
        zone: "America/New_York",
        friday: (2027, 3, 12),
        change: "2027-03-14T07:00:00Z",
        before: -300,
        after: -240,
        midnights: [
            "2027-03-12T05:00:00Z",
            "2027-03-13T05:00:00Z",
            "2027-03-14T05:00:00Z",
            "2027-03-15T04:00:00Z",
            "2027-03-16T04:00:00Z",
            "2027-03-17T04:00:00Z",
        ],
    },
    Window {
        zone: "America/New_York",
        friday: (2027, 11, 5),
        change: "2027-11-07T06:00:00Z",
        before: -240,
        after: -300,
        midnights: [
            "2027-11-05T04:00:00Z",
            "2027-11-06T04:00:00Z",
            "2027-11-07T04:00:00Z",
            "2027-11-08T05:00:00Z",
            "2027-11-09T05:00:00Z",
            "2027-11-10T05:00:00Z",
        ],
    },
    Window {
        zone: "Australia/Lord_Howe",
        friday: (2027, 4, 2),
        change: "2027-04-03T15:00:00Z",
        before: 660,
        after: 630,
        midnights: [
            "2027-04-01T13:00:00Z",
            "2027-04-02T13:00:00Z",
            "2027-04-03T13:00:00Z",
            "2027-04-04T13:30:00Z",
            "2027-04-05T13:30:00Z",
            "2027-04-06T13:30:00Z",
        ],
    },
    Window {
        zone: "Australia/Lord_Howe",
        friday: (2027, 10, 1),
        change: "2027-10-02T15:30:00Z",
        before: 630,
        after: 660,
        midnights: [
            "2027-09-30T13:30:00Z",
            "2027-10-01T13:30:00Z",
            "2027-10-02T13:30:00Z",
            "2027-10-03T13:00:00Z",
            "2027-10-04T13:00:00Z",
            "2027-10-05T13:00:00Z",
        ],
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    Job,
    Sync,
    Cap,
    LateCap,
}

impl Way {
    const fn hours(self) -> ActiveHoursMode {
        match self {
            Self::Job | Self::LateCap => ActiveHoursMode::Prefer,
            Self::Sync => ActiveHoursMode::Enforce,
            Self::Cap => ActiveHoursMode::Ignore,
        }
    }

    const fn capped(self) -> bool {
        matches!(self, Self::Cap | Self::LateCap)
    }
}

#[derive(Default)]
struct Tally {
    checked: [u32; 9],
    failed: [u32; 9],
    seen: Vec<(usize, String)>,
}

impl Tally {
    fn check(&mut self, sentence: usize, held: bool, seen: impl FnOnce() -> String) {
        self.checked[sentence - 1] += 1;
        if !held {
            self.failed[sentence - 1] += 1;
            // The first of each kind tell the story.
            if self.failed[sentence - 1] <= 12 {
                let seen = seen();
                println!("  sentence {sentence} did not hold: {seen}");
                self.seen.push((sentence, seen));
            }
        }
    }
}

fn instant(text: &str) -> Timestamp {
    text.parse().unwrap()
}

/// The wall clock of an instant, by the table of the window.
fn wall(window: &Window, at: Timestamp) -> civil::DateTime {
    let ahead = if at < instant(window.change) {
        window.before
    } else {
        window.after
    };
    TimeZone::UTC.to_datetime(at) + SignedDuration::from_mins(ahead)
}

/// Friday to Wednesday.
fn dates(window: &Window) -> Vec<civil::Date> {
    let (year, month, day) = window.friday;
    let mut date = civil::date(year, month, day);
    let mut all = vec![date];
    for _ in 0..5 {
        date = date.tomorrow().unwrap();
        all.push(date);
    }
    all
}

/// Whether the persona is in bed: neither the day of this date nor the one
/// of the date before covers the wall clock.
fn in_bed(seed: &Seed, local: civil::DateTime, rules: &DayRules) -> bool {
    let today = local.date();
    ![today.yesterday().unwrap(), today]
        .into_iter()
        .any(|date| day_of(seed, date, rules).contains(local))
}

fn at_midnight(date: civil::Date) -> civil::DateTime {
    date.to_datetime(civil::Time::midnight())
}

/// Minutes after the start of `date`.
fn minutes(local: civil::DateTime, date: civil::Date) -> i64 {
    local.duration_since(at_midnight(date)).as_secs() / 60
}

fn within(got: civil::DateTime, wanted: civil::DateTime, seconds: i64) -> bool {
    let late = got.duration_since(wanted);
    late >= SignedDuration::ZERO && late <= SignedDuration::from_secs(seconds)
}

/// A request that was told to come back later.
struct Told {
    asked: Timestamp,
    retry_at: Option<Timestamp>,
    /// Pages counted on the date it asked on.
    count: u32,
}

async fn days(window: &Window, way: Way, number: u8, seed: Seed, template: &Work, tally: &mut Tally) {
    let settings = config(&[]);
    let rules = settings.scheduler.active_hours.rules();
    let dates = dates(window);
    for (date, midnight) in dates.iter().zip(window.midnights) {
        // The table of this try against itself.
        assert_eq!(wall(window, instant(midnight)), at_midnight(*date));
    }
    let start = instant(window.midnights[0]);
    let end = instant(window.midnights[5]) + SignedDuration::from_hours(3);

    let mut one = persona(number, true);
    one.timezone = window.zone.to_owned();
    one.seed = seed;
    let id = one.id;
    let mut engines = settings.engines;
    engines.chromium.browser_major = Some(149);
    let backend = Arc::new(MemoryBackend::new(engines));
    backend.put_persona(one, true, network(number));
    let stored: Arc<dyn Backend> = backend.clone();
    let clock: Arc<dyn Clock> = Arc::new(TokioClock::starting_at(start));
    let scheduler = Scheduler::new(
        planner_rules(&settings),
        Seed::from_u64(SEED),
        stored,
        Arc::clone(&clock),
    );
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let running = tokio::spawn(Arc::clone(&scheduler).run(async move {
        let _ = stopped.await;
    }));

    let mut work = template.clone();
    work.active_hours = way.hours();
    work.priority = if way == Way::Sync {
        Priority::Sync
    } else {
        Priority::Job
    };
    let fixed = |ms: f64| Distribution::Uniform(Uniform { min: ms, max: ms });
    work.pacing.gap_ms = fixed(GAP_MS);
    work.pacing.burst_pages = IntRange {
        min: 1_000_000,
        max: 1_000_000,
    };
    work.pacing.burst_break_ms = fixed(0.0);
    work.pacing.visit_bursts = None;
    work.pacing.visit_break_ms = None;
    work.pacing.rest_ms = None;
    work.pacing.daily_cap_per_persona_per_domain = if way.capped() { CAP } else { 10_000 };
    work.pacing.domain_concurrency = 1;
    work.pacing.domain_rpm = 60;

    let name = format!("{} {} {way:?}", window.zone, dates[2]);
    let mut pages: Vec<Timestamp> = Vec::new();
    let mut counted: BTreeMap<civil::Date, u32> = BTreeMap::new();
    let mut told_in_all = 0_u32;
    // As one that does not wait: a refusal carries the moment to come back.
    let impatient = |now: Timestamp| {
        let mut work = work.clone();
        work.give_up_at = Some(now + SignedDuration::from_secs(1));
        work
    };

    while clock.now() < end {
        let asked = clock.now();
        let count = counted
            .get(&wall(window, asked).date())
            .copied()
            .unwrap_or(0);
        let (mut grant, told) = match scheduler.acquire(impatient(asked)).await {
            Ok(grant) => (grant, None),
            Err(Refused { reason, retry_at }) => {
                told_in_all += 1;
                let left = kage_core::duration::between(clock.now(), end);
                match tokio::time::timeout(left, scheduler.acquire(work.clone())).await {
                    Ok(Ok(grant)) => (
                        grant,
                        Some(Told {
                            asked,
                            retry_at,
                            count,
                        }),
                    ),
                    Ok(Err(refused)) => {
                        tally.check(2, false, || {
                            format!(
                                "{name}: waiting work was refused at {}: {refused:?}",
                                wall(window, clock.now())
                            )
                        });
                        break;
                    }
                    // The window is over; `reason` was the last word.
                    Err(_) => {
                        println!(
                            "  {name}: at the end waiting since {} ({reason:?}, retry_at {:?})",
                            wall(window, asked),
                            retry_at.map(|at| wall(window, at))
                        );
                        break;
                    }
                }
            }
        };
        let at = clock.now();
        if at >= end {
            break;
        }
        grant.begins();
        grant.complete(Completion {
            courtesy: Courtesy::Answered,
            blocked: false,
            proxy_failed: false,
        });
        let local = wall(window, at);
        let today = local.date();
        pages.push(at);
        let of_today = counted.entry(today).or_insert(0);
        *of_today += 1;
        let of_today = *of_today;

        tally.check(9, place::local_time(at, window.zone) == local, || {
            format!(
                "{name}: at {at} Kage reads {}, the table {local}",
                place::local_time(at, window.zone)
            )
        });
        if way.hours() != ActiveHoursMode::Ignore {
            let night = local.time() >= civil::time(0, 50, 0, 0)
                && local.time() < civil::time(6, 10, 0, 0);
            tally.check(1, !night && !in_bed(&seed, local, &rules), || {
                let day = day_of(&seed, today, &rules);
                format!(
                    "{name}: a page at {local} ({at}); that date's day is {} to {}",
                    day.up, day.to_bed
                )
            });
        }
        let state = backend.domain_state(id, SITE);
        let stored = state.map(|state| (state.counter_day, state.requests_today));
        tally.check(6, stored == Some((Some(today), of_today)), || {
            format!("{name}: after the page at {local} stored {stored:?}, wanted {today} and {of_today}")
        });

        if let Some(told) = told {
            let asked_local = wall(window, told.asked);
            let honest = told
                .retry_at
                .is_some_and(|retry| retry.duration_since(at).abs().as_secs() <= 5);
            tally.check(7, honest, || {
                format!(
                    "{name}: asked at {asked_local} ({} counted), retry_at {:?}, read at {local}",
                    told.count,
                    told.retry_at.map(|retry| wall(window, retry))
                )
            });
        }

        // At once again: the gap has not run out, so it is told when.
        let again = clock.now();
        match scheduler.acquire(impatient(again)).await {
            Ok(second) => {
                drop(second);
                tally.check(7, false, || {
                    format!("{name}: a second page was offered at once after {local}")
                });
            }
            Err(Refused { retry_at, .. }) => {
                if way.capped() && of_today >= CAP {
                    let next = dates
                        .iter()
                        .position(|date| *date == today)
                        .and_then(|index| window.midnights.get(index + 1))
                        .map(|text| instant(text));
                    if let Some(midnight) = next {
                        let honest = retry_at.is_some_and(|retry| {
                            retry.duration_since(midnight).abs().as_secs() <= 1
                        });
                        tally.check(7, honest, || {
                            format!(
                                "{name}: at the cap at {local}, retry_at {:?} ({retry_at:?}), local midnight is {midnight}",
                                retry_at.map(|retry| wall(window, retry))
                            )
                        });
                    }
                }
                if way.hours() != ActiveHoursMode::Ignore
                    && let Some(retry) = retry_at
                {
                    let then = wall(window, retry);
                    tally.check(8, !in_bed(&seed, then, &rules), || {
                        format!("{name}: after the page at {local} retry_at is {then}, when it is in bed")
                    });
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(601)).await;
    }

    let _ = stop.send(());
    running.await.unwrap();

    let walls: Vec<civil::DateTime> = pages.iter().map(|at| wall(window, *at)).collect();
    println!(
        "{name}: seed {seed}, {} pages, {told_in_all} times told to come back",
        walls.len()
    );
    let mut firsts = Vec::new();
    let mut lasts = Vec::new();
    for (index, date) in dates.iter().take(5).copied().enumerate() {
        let seconds = instant(window.midnights[index + 1])
            .duration_since(instant(window.midnights[index]))
            .as_secs();
        let day = day_of(&seed, date, &rules);
        if way.capped() {
            let of_date: Vec<_> = walls.iter().filter(|local| local.date() == date).collect();
            println!("  {date} ({seconds} s): {of_date:?}");
            tally.check(4, of_date.len() == CAP as usize, || {
                format!("{name}: {} pages on {date} of {seconds} s: {of_date:?}", of_date.len())
            });
            let before = day_of(&seed, date.yesterday().unwrap(), &rules);
            // Up past midnight, or the hour not looked at: at midnight.
            let wanted = if way == Way::Cap || before.to_bed > at_midnight(date) {
                at_midnight(date)
            } else {
                day.up
            };
            let slack = if wanted == at_midnight(date) { 30 } else { 60 };
            let first = of_date.first().map(|local| **local);
            tally.check(5, first.is_some_and(|first| within(first, wanted, slack)), || {
                format!("{name}: the first page of {date} at {first:?}, wanted {wanted}")
            });
        } else {
            // A persona's day runs past midnight: cut at 03:00.
            let from = at_midnight(date) + SignedDuration::from_hours(3);
            let until = from + SignedDuration::from_hours(24);
            let of_day: Vec<civil::DateTime> = walls
                .iter()
                .copied()
                .filter(|local| *local >= from && *local < until)
                .collect();
            let (first, last) = (of_day.first().copied(), of_day.last().copied());
            println!(
                "  {date} ({seconds} s): {} pages, {first:?} to {last:?}; its day {} to {}",
                of_day.len(),
                day.up,
                day.to_bed
            );
            let morning = first.is_some_and(|first| {
                within(first, day.up, 60) && first.time() < civil::time(8, 51, 0, 0)
            });
            let evening = last.is_some_and(|last| {
                within(day.to_bed, last, 605) && minutes(last, date) >= 21 * 60 + 55
            });
            tally.check(2, morning && evening, || {
                format!(
                    "{name}: {date} read {first:?} to {last:?}, its day {} to {}",
                    day.up, day.to_bed
                )
            });
            firsts.extend(first.map(|first| minutes(first, date)));
            lasts.extend(last.map(|last| minutes(last, date)));
        }
    }
    if !way.capped() {
        let band = |all: &[i64]| {
            all.iter().max().copied().unwrap_or(0) - all.iter().min().copied().unwrap_or(0)
        };
        tally.check(3, band(&firsts) <= 41 && band(&lasts) <= 51, || {
            format!("{name}: first pages at minute {firsts:?}, last at {lasts:?}")
        });
    }
}

#[tokio::test(start_paused = true)]
async fn a_personas_day_across_the_change_of_the_clocks() {
    let mut world = World::new(1, DEFAULT_DOMAINS);
    let template = world.work(SITE, Render::Browser, Priority::Job);
    world.shut_down().await;
    let rules = config(&[]).scheduler.active_hours.rules();
    println!("seed {SEED}");

    let mut tally = Tally::default();
    for (index, window) in WINDOWS.iter().enumerate() {
        let number = u8::try_from(index / 2).unwrap();
        let change = instant(window.change);
        for at in [change - SignedDuration::from_secs(1), change] {
            let kage = place::local_time(at, window.zone);
            println!("{} at {at}: {kage}", window.zone);
            tally.check(9, kage == wall(window, at), || {
                format!("{}: at {at} Kage reads {kage}, the table {}", window.zone, wall(window, at))
            });
        }
        let seed = Seed::from_u64(SEED + u64::from(number));
        for way in [Way::Job, Way::Sync, Way::Cap] {
            days(window, way, number, seed, &template, &mut tally).await;
        }
        // One that is still up at midnight on every night of the window.
        let dates = dates(window);
        let late = (SEED + 100..SEED + 100_000).map(Seed::from_u64).find(|seed| {
            let thursday = dates[0].yesterday().unwrap();
            std::iter::once(thursday)
                .chain(dates.iter().take(5).copied())
                .all(|date| {
                    day_of(seed, date, &rules).to_bed > at_midnight(date.tomorrow().unwrap())
                })
        });
        match late {
            Some(late) => days(window, Way::LateCap, number, late, &template, &mut tally).await,
            None => println!("NOT MET {} {}: no persona up past every midnight", window.zone, dates[2]),
        }
    }

    for (index, text) in SENTENCES.iter().enumerate() {
        let (checked, failed) = (tally.checked[index], tally.failed[index]);
        let number = index + 1;
        if checked == 0 {
            println!("NOT MET {number}. {text}: never looked at");
        } else if failed == 0 {
            println!("PASS {number}. {text} ({checked} looks)");
        } else {
            println!("FAIL {number}. {text}: {failed} of {checked} looks");
        }
    }
    assert!(tally.seen.is_empty(), "{:#?}", tally.seen);
}
