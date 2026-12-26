//! The scheduler's grants and the gate above the persona manager's own
//! browser work (spec §11, follow-up F27), on a paused clock.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::too_many_lines)]

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{DEFAULT_DOMAINS, World, id, network, persona};
use jiff::SignedDuration;
use kage_browser::contract::{EXAMPLES_JSON, PageResult};
use kage_browser::{BrowserError, Navigation};
use kage_core::domain::{BreakerState, DomainBreaker, IDLE_DOMAIN, Render};
use kage_core::outcome::Outcome;
use kage_core::persona::place;
use kage_core::schedule::breaker::{Admission, BreakerChange};
use kage_core::schedule::planner::{Completion, Leg, Refusal, Work};
use kage_core::schedule::politeness::Courtesy;
use kage_core::schedule::queue::Priority;
use kage_persona::{BrowserGate, Held, Judged, Purpose};
use kage_scheduler::{Backend as _, Meter, SchedulerGate};
use tokio::sync::Notify;

const ANSWERED: Completion = Completion {
    courtesy: Courtesy::Answered,
    blocked: false,
    proxy_failed: false,
};

/// Lets the scheduler's loop run until it has nothing to do.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(1)).await;
}

fn gate(world: &World) -> SchedulerGate {
    SchedulerGate::new(
        Arc::clone(&world.scheduler),
        Arc::clone(&world.verdicts),
        None,
    )
}

/// A page a browser loaded with `status`.
fn page(status: i64) -> PageResult {
    let examples: serde_json::Value = serde_json::from_str(EXAMPLES_JSON).unwrap();
    let mut page: PageResult = serde_json::from_value(examples["PageResult"][0].clone()).unwrap();
    page.error = None;
    page.status = Some(status);
    page.headers = Vec::new();
    "https://news.example/".clone_into(&mut page.final_url);
    page.documents = Vec::new();
    page.challenge.interstitial = false;
    page.challenge.resolved = None;
    page.challenge.marker = None;
    page.challenge.script_hosts = Vec::new();
    page.dom_html = Some(format!(
        "<html><head><title>News</title></head><body>{}</body></html>",
        "<p>The council met on Tuesday and agreed on the budget for the coming year.</p>"
            .repeat(60)
    ));
    page
}

#[tokio::test(start_paused = true)]
async fn a_grant_holds_a_persona_and_a_session_until_it_ends() {
    let mut world = World::new(1, DEFAULT_DOMAINS);

    let grant = world
        .scheduler
        .acquire(world.work("a.example", Render::Browser, Priority::Sync))
        .await
        .unwrap();

    let dispatch = grant.dispatch().clone();
    assert_eq!(dispatch.persona, id(0));
    assert_eq!(dispatch.domain, "a.example");
    assert_eq!(dispatch.render, Render::Browser);
    assert!(dispatch.starts_visit && !dispatch.trial);
    assert_eq!(world.scheduler.in_flight(Render::Browser), 1);
    assert_eq!(world.scheduler.in_flight(Render::Http), 0);
    // The page is counted the moment it leaves, before any other is
    // planned.
    let state = world.backend.domain_state(id(0), "a.example").unwrap();
    assert_eq!(state.requests_today, 1);
    assert_eq!(state.last_request_at, Some(world.now()));

    // The persona makes one attempt at a time: other work waits for it,
    // and a caller that stops waiting leaves the queue.
    let waited = tokio::time::timeout(
        Duration::from_secs(20),
        world
            .scheduler
            .acquire(world.work("b.example", Render::Http, Priority::Sync)),
    )
    .await;
    assert!(waited.is_err());
    assert_eq!(world.scheduler.depth(Priority::Sync), 0);

    grant.complete(ANSWERED);
    assert_eq!(world.scheduler.in_flight(Render::Browser), 0);
    let next = world
        .scheduler
        .acquire(world.work("b.example", Render::Http, Priority::Sync))
        .await
        .unwrap();
    assert_eq!(next.dispatch().persona, id(0));
    assert_eq!(world.scheduler.in_flight(Render::Http), 1);

    // A grant that is only dropped gives everything back as well.
    drop(next);
    assert_eq!(world.scheduler.in_flight(Render::Http), 0);
    let again = world
        .scheduler
        .acquire(world.work("c.example", Render::Http, Priority::Sync))
        .await
        .unwrap();
    assert_eq!(again.dispatch().persona, id(0));
    again.complete(ANSWERED);
    world.shut_down().await;
}

/// F283: a turn that nobody used, because its caller stopped waiting while
/// it was counted, or let go of it before the attempt, is no page of the
/// persona's day on any of its sites, and gives the breakers' trials back.
#[tokio::test(start_paused = true)]
async fn a_turn_that_nobody_used_leaves_nothing_behind() {
    let sites = ["a.example", "b.example"];
    let mut world = World::new(1, DEFAULT_DOMAINS);
    let earlier = world.now();
    world
        .backend
        .with_domain_state(id(0), "b.example", |state| {
            state.last_request_at = Some(earlier);
        });
    for site in sites {
        let rules = world.verdicts.breaker_rules(site);
        for _ in 0..rules.threshold {
            let now = world.now();
            let blocked = world.backend.breaker_block(site, &rules, now).await;
            blocked.unwrap();
        }
    }
    tokio::time::sleep(Duration::from_hours(3)).await;
    let flow = |world: &World| {
        let work = world.work("a.example", Render::Browser, Priority::Sync);
        let later = Leg {
            domain: "b.example".to_owned(),
            pacing: work.pacing,
            active_hours: work.active_hours,
            breaker_threshold: work.breaker_threshold,
            breaker_pause: work.breaker_pause,
        };
        Work {
            legs: vec![later],
            ..work
        }
    };
    let left = |world: &World| {
        sites.map(|site| {
            let state = world.backend.domain_state(id(0), site);
            let breaker = world.backend.breaker(site).unwrap();
            (
                state.map(|state| (state.requests_today, state.last_request_at)),
                breaker.trial_started_at.is_some(),
            )
        })
    };
    let nothing = [(Some((0, None)), false), (Some((0, Some(earlier))), false)];

    // Its caller goes while the first site is being counted.
    let counting = Arc::new(Notify::new());
    world.backend.hold_counting(Some(Arc::clone(&counting)));
    let scheduler = Arc::clone(&world.scheduler);
    let work = flow(&world);
    let caller = tokio::spawn(async move { scheduler.acquire(work).await });
    settle().await;
    assert_eq!(world.scheduler.in_flight(Render::Browser), 1);
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());
    counting.notify_one();
    settle().await;
    world.backend.hold_counting(None);
    counting.notify_one();
    settle().await;
    assert_eq!(world.scheduler.in_flight(Render::Browser), 0);
    assert_eq!(left(&world), nothing);

    // Its caller has it and lets go of it before the attempt. The next work
    // is the trial at once.
    let grant = world.scheduler.acquire(flow(&world)).await.unwrap();
    let now = Some(world.now());
    assert!(grant.dispatch().trial && grant.dispatch().legs[0].trial);
    assert_eq!(left(&world), [(Some((1, now)), true); 2]);
    drop(grant);
    settle().await;
    assert_eq!(left(&world), nothing);

    // An attempt that began may have asked: it is counted.
    let mut grant = world.scheduler.acquire(flow(&world)).await.unwrap();
    let now = Some(world.now());
    grant.begins();
    drop(grant);
    settle().await;
    assert_eq!(left(&world), [(Some((1, now)), true); 2]);
    world.shut_down().await;
}

/// F440: a turn gives back its own trial of a paused site, not the one of a
/// later request that was let through once the first one's time was up.
#[tokio::test(start_paused = true)]
async fn a_turn_gives_back_no_trial_but_its_own() {
    let site = "a.example";
    let mut world = World::new(3, DEFAULT_DOMAINS);
    let rules = world.verdicts.breaker_rules(site);
    let pause = async |world: &World| {
        for _ in 0..rules.threshold {
            let now = world.now();
            let blocked = world.backend.breaker_block(site, &rules, now).await;
            blocked.unwrap();
        }
        tokio::time::sleep(Duration::from_hours(3)).await;
    };
    let trial = |world: &World| world.backend.breaker(site).unwrap().trial_started_at;
    let work = |world: &World| world.work(site, Render::Browser, Priority::Sync);
    pause(&world).await;

    // The first is still held when its time is up, and the next one goes.
    let first = world.scheduler.acquire(work(&world)).await.unwrap();
    assert!(first.dispatch().trial);
    tokio::time::sleep(rules.trial_timeout + Duration::from_mins(1)).await;
    let second = world.scheduler.acquire(work(&world)).await.unwrap();
    assert!(second.dispatch().trial);
    let began = trial(&world);
    assert_eq!(began, Some(second.dispatch().at));
    assert_ne!(began, Some(first.dispatch().at));
    drop(first);
    settle().await;
    assert_eq!(trial(&world), began);
    let refused = world.scheduler.acquire(work(&world)).await.unwrap_err();
    assert_eq!(refused.reason, Refusal::DomainPaused);
    drop(second);
    settle().await;
    assert_eq!(trial(&world), None);
    world.shut_down().await;
}

/// F451: another server's request takes the trial of a paused site after
/// this one was chosen as it: this one does not leave, is told what it
/// would have been told a moment later, and leaves nothing behind, on none
/// of a flow's sites. Where the site has answered the other meanwhile, this
/// one goes.
#[tokio::test(start_paused = true)]
async fn a_request_whose_trial_another_server_took_does_not_leave() {
    let sites = ["a.example", "b.example"];
    let mut world = World::new(1, DEFAULT_DOMAINS);
    let rules = world.verdicts.breaker_rules(sites[0]);
    for site in sites {
        for _ in 0..rules.threshold {
            let now = world.now();
            let blocked = world.backend.breaker_block(site, &rules, now).await;
            blocked.unwrap();
        }
    }
    tokio::time::sleep(Duration::from_hours(3)).await;
    let page = |world: &World| world.work(sites[0], Render::Browser, Priority::Sync);
    let flow = |world: &World, from: &str, to: &str| {
        let work = world.work(from, Render::Browser, Priority::Sync);
        let later = Leg {
            domain: to.to_owned(),
            pacing: work.pacing,
            active_hours: work.active_hours,
            breaker_threshold: work.breaker_threshold,
            breaker_pause: work.breaker_pause,
        };
        Work {
            legs: vec![later],
            ..work
        }
    };
    let trials =
        |world: &World| sites.map(|it| world.backend.breaker(it).unwrap().trial_started_at);
    let read = |world: &World| {
        sites.map(|site| {
            let state = world.backend.domain_state(id(0), site);
            state.map_or((0, None), |state| {
                (state.requests_today, state.last_request_at)
            })
        })
    };
    // Asks for `work`, and has another server's request take the trial of
    // `site` while this one is counted on its first site. An hour on, the
    // sites' own pacing holds nothing back.
    let overtaken = async |world: &World, work: Work, site: &str, answers: bool| {
        tokio::time::sleep(Duration::from_hours(1)).await;
        let counting = Arc::new(Notify::new());
        world.backend.hold_counting(Some(Arc::clone(&counting)));
        let scheduler = Arc::clone(&world.scheduler);
        let caller = tokio::spawn(async move { scheduler.acquire(work).await });
        settle().await;
        assert_eq!(world.scheduler.in_flight(Render::Browser), 1);
        world.backend.hold_counting(None);
        let other = world.now();
        let taken = world.backend.dispatched(id(9), site, Some(rules), other);
        assert_eq!(taken.await.unwrap().admission, Some(Admission::Trial));
        if answers {
            let closed = world.backend.breaker_success(site, other).await;
            assert_eq!(closed.unwrap(), BreakerChange::Closed);
        }
        counting.notify_one();
        (caller.await.unwrap(), other)
    };
    let timeout = SignedDuration::try_from(rules.trial_timeout).unwrap();

    // Two flows that cross take the sites' trials in one order, so that
    // they cannot each keep the other from its second one.
    let counting = Arc::new(Notify::new());
    world.backend.hold_counting(Some(Arc::clone(&counting)));
    let scheduler = Arc::clone(&world.scheduler);
    let work = flow(&world, sites[1], sites[0]);
    let caller = tokio::spawn(async move { scheduler.acquire(work).await });
    settle().await;
    counting.notify_one();
    settle().await;
    assert!(matches!(trials(&world), [Some(_), None]));
    world.backend.hold_counting(None);
    counting.notify_one();
    drop(caller.await.unwrap().unwrap());
    settle().await;
    assert_eq!(trials(&world), [None; 2]);

    // The second site of a flow: the first one's trial goes back as well.
    let work = flow(&world, sites[0], sites[1]);
    let (answer, other) = overtaken(&world, work, sites[1], false).await;
    let refused = answer.unwrap_err();
    assert_eq!(refused.reason, Refusal::DomainPaused);
    assert_eq!(refused.retry_at, Some(other + timeout));
    settle().await;
    assert_eq!(trials(&world), [None, Some(other)]);
    assert_eq!(read(&world), [(0, None); 2]);
    assert_eq!(world.scheduler.in_flight(Render::Browser), 0);

    let work = page(&world);
    let (answer, other) = overtaken(&world, work, sites[0], false).await;
    let refused = answer.unwrap_err();
    assert_eq!(refused.reason, Refusal::DomainPaused);
    assert_eq!(refused.retry_at, Some(other + timeout));
    settle().await;
    assert_eq!(trials(&world)[0], Some(other));
    assert_eq!(read(&world)[0], (0, None));

    // The other server's request came back with an answer.
    let work = page(&world);
    let (answer, _) = overtaken(&world, work, sites[0], true).await;
    let grant = answer.unwrap();
    assert_eq!(read(&world)[0], (1, Some(grant.dispatch().at)));
    grant.complete(ANSWERED);
    world.shut_down().await;
}

/// F283: a store that fails halfway takes the page back once, however often
/// the scheduler tries.
#[tokio::test(start_paused = true)]
async fn a_turn_whose_give_back_fails_goes_back_once() {
    let mut world = World::new(1, DEFAULT_DOMAINS);
    let rules = world.verdicts.breaker_rules("a.example");
    for _ in 0..rules.threshold {
        let now = world.now();
        let blocked = world.backend.breaker_block("a.example", &rules, now).await;
        blocked.unwrap();
    }
    tokio::time::sleep(Duration::from_hours(3)).await;
    let today = place::local_day(world.now(), "Europe/Berlin");
    world
        .backend
        .with_domain_state(id(0), "a.example", |state| {
            state.requests_today = 5;
            state.counter_day = Some(today);
        });
    let work = world.work("a.example", Render::Browser, Priority::Sync);
    let grant = world.scheduler.acquire(work).await.unwrap();
    assert!(grant.dispatch().trial);
    world.backend.fail_releases(2);
    drop(grant);
    tokio::time::sleep(Duration::from_mins(5)).await;
    let state = world.backend.domain_state(id(0), "a.example").unwrap();
    assert_eq!(state.requests_today, 5);
    let breaker = world.backend.breaker("a.example").unwrap();
    assert_eq!(breaker.trial_started_at, None);
    world.shut_down().await;
}

/// F598: a give-back that waits, for a lock say, holds up no other site's
/// work, and is finished when it can be, also as the server stops.
#[tokio::test(start_paused = true)]
async fn a_give_back_that_waits_holds_up_no_other_site() {
    for stops in [false, true] {
        let mut world = World::new(2, DEFAULT_DOMAINS);
        let work = |site| world.work(site, Render::Browser, Priority::Sync);
        let (first, other) = (work("a.example"), work("b.example"));
        let grant = world.scheduler.acquire(first).await.unwrap();
        let persona = grant.dispatch().persona;
        let giving = Arc::new(Notify::new());
        world.backend.hold_giving_back(Some(Arc::clone(&giving)));
        drop(grant);
        settle().await;
        let other = world.scheduler.acquire(other);
        let other = tokio::time::timeout(Duration::from_secs(10), other).await;
        let mut other = other.expect("the other site got its turn").unwrap();
        other.begins();
        other.complete(ANSWERED);
        let read = |world: &World| {
            let state = world.backend.domain_state(persona, "a.example");
            state.map_or(0, |state| state.requests_today)
        };
        assert_eq!(read(&world), 1);
        world.backend.hold_giving_back(None);
        giving.notify_one();
        if !stops {
            settle().await;
            assert_eq!(read(&world), 0);
        }
        world.shut_down().await;
        assert_eq!(read(&world), 0);
    }
}

/// F283: a turn whose taking back is cut short goes back all the same.
#[tokio::test(start_paused = true)]
async fn a_give_back_that_is_cut_short_is_finished() {
    let mut world = World::new(1, DEFAULT_DOMAINS);
    let work = world.work("a.example", Render::Browser, Priority::Sync);
    let mut grant = world.scheduler.acquire(work).await.unwrap();
    let giving = Arc::new(Notify::new());
    world.backend.hold_giving_back(Some(Arc::clone(&giving)));
    let cut = tokio::time::timeout(Duration::from_secs(1), grant.take_back()).await;
    assert!(cut.is_err());
    world.backend.hold_giving_back(None);
    drop(grant);
    settle().await;
    let state = world.backend.domain_state(id(0), "a.example").unwrap();
    assert_eq!((state.requests_today, state.last_request_at), (0, None));
    world.shut_down().await;
}

/// F283: a turn that comes back while a pass reads the facts is not counted
/// in what that pass decides: here the last page of the persona's day.
#[tokio::test(start_paused = true)]
async fn a_turn_that_comes_back_while_the_facts_are_read_is_not_counted() {
    for dropped in [true, false] {
        comes_back_while_the_facts_are_read(dropped).await;
    }
}

/// The turn comes back by being dropped, or by being taken back.
async fn comes_back_while_the_facts_are_read(dropped: bool) {
    let mut world = World::new(1, DEFAULT_DOMAINS);
    let work = world.work("a.example", Render::Browser, Priority::Sync);
    let today = place::local_day(world.now(), "Europe/Berlin");
    let last = work.pacing.daily_cap_per_persona_per_domain - 1;
    world
        .backend
        .with_domain_state(id(0), "a.example", |state| {
            state.requests_today = last;
            state.counter_day = Some(today);
        });
    let mut grant = world.scheduler.acquire(work.clone()).await.unwrap();
    let looking = Arc::new(Notify::new());
    world.backend.hold_looking(Some(Arc::clone(&looking)));
    let next = Work {
        wall_ends: Some(world.now() + SignedDuration::from_mins(3)),
        ..work
    };
    let scheduler = Arc::clone(&world.scheduler);
    let caller = tokio::spawn(async move { scheduler.acquire(next).await });
    settle().await;
    if dropped {
        drop(grant);
    } else {
        grant.take_back().await.unwrap();
        grant.complete(ANSWERED);
    }
    world.backend.hold_looking(None);
    looking.notify_one();
    let grant = caller.await.unwrap().unwrap();
    assert_eq!(grant.dispatch().persona, id(0));
    drop(grant);
    world.shut_down().await;
}

/// F599: a site turns an attempt away while a pass reads the facts: what was
/// read before says nothing of it, and no other request goes there.
#[tokio::test(start_paused = true)]
async fn a_block_while_the_facts_are_read_is_seen() {
    let site = "a.example";
    let mut world = World::new(2, DEFAULT_DOMAINS);
    let work = world.work(site, Render::Browser, Priority::Sync);
    let mut grant = world.scheduler.acquire(work.clone()).await.unwrap();
    grant.begins();
    // Past the spacing of visits.
    tokio::time::sleep(Duration::from_mins(5)).await;
    let looking = Arc::new(Notify::new());
    world.backend.hold_looking(Some(Arc::clone(&looking)));
    let scheduler = Arc::clone(&world.scheduler);
    let caller = tokio::spawn(async move { scheduler.acquire(work).await });
    settle().await;
    let rules = world.verdicts.breaker_rules(site);
    for _ in 0..rules.threshold {
        let now = world.now();
        let blocked = world.backend.breaker_block(site, &rules, now).await;
        blocked.unwrap();
    }
    grant.complete(Completion {
        blocked: true,
        ..ANSWERED
    });
    world.backend.hold_looking(None);
    looking.notify_one();
    let refused = caller.await.unwrap().unwrap_err();
    assert_eq!(refused.reason, Refusal::DomainPaused);
    world.shut_down().await;
}

/// F283: a visit that a turn nobody used was to begin holds no seat on the
/// site: another persona reads there without waiting for its gap.
#[tokio::test(start_paused = true)]
async fn a_turn_that_nobody_used_begins_no_visit() {
    let patient = "defaults: { pacing: patient, active_hours: ignore }\ndomains: {}\n";
    let mut world = World::new(2, patient);
    let mut work = world.work("a.example", Render::Browser, Priority::Job);
    work.pacing.domain_concurrency = 1;
    let later = Leg {
        domain: "b.example".to_owned(),
        pacing: work.pacing,
        active_hours: work.active_hours,
        breaker_threshold: work.breaker_threshold,
        breaker_pause: work.breaker_pause,
    };
    let flow = Work {
        legs: vec![later],
        ..work.clone()
    };
    let on_the_later = world.work("b.example", Render::Browser, Priority::Job);
    let grant = world.scheduler.acquire(flow).await.unwrap();
    let first = grant.dispatch().persona;
    assert!(grant.dispatch().starts_visit && grant.dispatch().legs[0].starts_visit);
    drop(grant);
    for (site, next) in [
        ("a.example", work.clone()),
        (
            "b.example",
            Work {
                pacing: work.pacing,
                ..on_the_later
            },
        ),
    ] {
        let asked = world.now();
        let grant = world.scheduler.acquire(next).await.unwrap();
        // The site's own spacing of requests, and no gap of a visit.
        let waited = world.now() - asked;
        assert!(waited < SignedDuration::from_secs(5), "{site}: {waited}");
        assert_ne!(grant.dispatch().persona, first, "{site}");
        drop(grant);
    }
    world.shut_down().await;
}

/// F283: the pass that ends with the server takes back what nobody used.
#[tokio::test(start_paused = true)]
async fn a_turn_nobody_used_goes_back_when_the_server_stops_too() {
    let mut world = World::new(1, DEFAULT_DOMAINS);
    let counting = Arc::new(Notify::new());
    world.backend.hold_counting(Some(Arc::clone(&counting)));
    let scheduler = Arc::clone(&world.scheduler);
    let work = world.work("a.example", Render::Browser, Priority::Sync);
    let caller = tokio::spawn(async move { scheduler.acquire(work).await });
    settle().await;
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());
    counting.notify_one();
    world.shut_down().await;
    let state = world.backend.domain_state(id(0), "a.example").unwrap();
    assert_eq!((state.requests_today, state.last_request_at), (0, None));
}

#[tokio::test(start_paused = true)]
async fn the_caps_hold_however_much_waits() {
    let mut world = World::with(
        8,
        true,
        DEFAULT_DOMAINS,
        &[
            ("KAGE__SCHEDULER__MAX_BROWSER_SESSIONS", "2"),
            ("KAGE__SCHEDULER__MAX_HTTP_INFLIGHT", "3"),
        ],
    );
    let held = Arc::new(Mutex::new(Vec::new()));
    let mut tasks = Vec::new();
    for number in 0..6 {
        for render in [Render::Browser, Render::Http] {
            let scheduler = Arc::clone(&world.scheduler);
            let work = world.work(
                &format!("{}-{number}.example", render.as_str()),
                render,
                Priority::Job,
            );
            let held = Arc::clone(&held);
            tasks.push(tokio::spawn(async move {
                let grant = scheduler.acquire(work).await.unwrap();
                held.lock().unwrap().push(grant);
            }));
        }
    }

    tokio::time::sleep(Duration::from_mins(2)).await;

    // Eight personas are free and twelve attempts want one: two browser
    // sessions and three http requests are all that is in flight.
    assert_eq!(world.scheduler.in_flight(Render::Browser), 2);
    assert_eq!(world.scheduler.in_flight(Render::Http), 3);
    assert_eq!(world.scheduler.depth(Priority::Job), 7);
    assert_eq!(held.lock().unwrap().len(), 5);

    // Every attempt that ends lets one that waits go.
    for _ in 0..12 {
        let granted: Vec<_> = held.lock().unwrap().drain(..).collect();
        for grant in granted {
            grant.complete(ANSWERED);
        }
        tokio::time::sleep(Duration::from_mins(2)).await;
        assert!(world.scheduler.in_flight(Render::Browser) <= 2);
        assert!(world.scheduler.in_flight(Render::Http) <= 3);
    }
    for task in tasks {
        task.await.unwrap();
    }
    assert_eq!(world.scheduler.depth(Priority::Job), 0);
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_synchronous_request_leaves_before_a_job_that_waited_longer() {
    let mut world = World::new(1, DEFAULT_DOMAINS);
    let first = world
        .scheduler
        .acquire(world.work("a.example", Render::Browser, Priority::Sync))
        .await
        .unwrap();
    let order = Arc::new(Mutex::new(Vec::new()));
    let mut tasks = Vec::new();
    for (name, priority) in [("job", Priority::Job), ("sync", Priority::Sync)] {
        let scheduler = Arc::clone(&world.scheduler);
        let work = world.work(&format!("{name}.example"), Render::Browser, priority);
        let order = Arc::clone(&order);
        tasks.push(tokio::spawn(async move {
            let grant = scheduler.acquire(work).await.unwrap();
            order.lock().unwrap().push(name);
            tokio::time::sleep(Duration::from_secs(1)).await;
            grant.complete(ANSWERED);
        }));
        // The job asks first.
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    assert_eq!(world.scheduler.depth(Priority::Job), 1);
    assert_eq!(world.scheduler.depth(Priority::Sync), 1);

    first.complete(ANSWERED);
    for task in tasks {
        task.await.unwrap();
    }

    assert_eq!(*order.lock().unwrap(), ["sync", "job"]);
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_request_is_refused_at_once_when_nobody_can_ever_serve_it() {
    let mut world = World::with(2, false, DEFAULT_DOMAINS, &[]);

    // No persona of this pool has an http path: the level is unavailable,
    // which no wait changes.
    let refused = world
        .scheduler
        .acquire(world.work("a.example", Render::Http, Priority::Sync))
        .await
        .unwrap_err();

    assert_eq!(refused.reason, Refusal::LevelUnavailable);
    assert_eq!(refused.retry_at, None);
    assert_eq!(world.scheduler.depth(Priority::Sync), 0);
    world.shut_down().await;

    // And everything is refused once the scheduler stopped.
    let refused = world
        .scheduler
        .acquire(world.work("a.example", Render::Browser, Priority::Sync))
        .await
        .unwrap_err();
    assert_eq!(refused.reason, Refusal::ShuttingDown);
}

#[tokio::test(start_paused = true)]
async fn the_managers_own_work_takes_a_personas_browser_through_the_scheduler() {
    let mut world = World::with(
        3,
        true,
        DEFAULT_DOMAINS,
        &[("KAGE__SCHEDULER__MAX_BROWSER_SESSIONS", "2")],
    );
    let gate = gate(&world);
    let warmup = Purpose::Warmup {
        domain: "news.example",
    };
    settle().await;

    let permit = gate.reserve(&persona(0, true), warmup).await.unwrap();

    // The visit holds the persona and one of the two browser sessions.
    assert_eq!(world.scheduler.in_flight(Render::Browser), 1);
    assert_eq!(
        gate.reserve(&persona(0, true), warmup).await.unwrap_err(),
        Held::PersonaBusy
    );
    // Real work does not get the persona meanwhile: another one serves.
    let grant = world
        .scheduler
        .acquire(world.work("shop.example", Render::Browser, Priority::Sync))
        .await
        .unwrap();
    assert_ne!(grant.dispatch().persona, id(0));
    // Both sessions are taken now: a third persona's self-test waits.
    let third = if grant.dispatch().persona == id(1) {
        2
    } else {
        1
    };
    let selftest = Purpose::Selftest { operator: false };
    assert_eq!(
        gate.reserve(&persona(third, true), selftest)
            .await
            .unwrap_err(),
        Held::NoSession
    );
    // A persona that is making an attempt is not interrupted either.
    assert_eq!(
        gate.reserve(&persona(3 - third, true), selftest)
            .await
            .unwrap_err(),
        Held::PersonaBusy
    );

    // The visit ends: the session is free again.
    drop(permit);
    assert_eq!(world.scheduler.in_flight(Render::Browser), 1);
    let permit = gate.reserve(&persona(third, true), selftest).await.unwrap();
    assert_eq!(world.scheduler.in_flight(Render::Browser), 2);
    drop(permit);
    grant.complete(ANSWERED);
    assert_eq!(world.scheduler.in_flight(Render::Browser), 0);
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_persona_the_scheduler_has_not_seen_yet_waits_one_pass() {
    let mut world = World::new(1, DEFAULT_DOMAINS);
    let gate = gate(&world);
    settle().await;
    // Generated a moment ago.
    world
        .backend
        .put_persona(persona(5, true), true, network(5));
    let selftest = Purpose::Selftest { operator: true };

    assert_eq!(
        gate.reserve(&persona(5, true), selftest).await.unwrap_err(),
        Held::NoSession
    );

    settle().await;
    let permit = gate.reserve(&persona(5, true), selftest).await;
    assert!(permit.is_ok(), "{permit:?}");
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn the_stops_hold_for_the_managers_work_but_not_for_an_operators_self_test() {
    let mut world = World::new(2, DEFAULT_DOMAINS);
    let gate = gate(&world);
    let warmup = Purpose::Warmup {
        domain: "news.example",
    };
    let scheduled = Purpose::Selftest { operator: false };
    let asked = Purpose::Selftest { operator: true };
    settle().await;

    // A leak is on record: nothing of the manager's own leaves.
    world.backend.set_egress_unsafe(true);
    for purpose in [warmup, scheduled] {
        assert_eq!(
            gate.reserve(&persona(0, true), purpose).await.unwrap_err(),
            Held::Stopped("egress_unsafe")
        );
    }
    // The operator's own self-test is how the leak is looked into.
    drop(gate.reserve(&persona(0, true), asked).await.unwrap());
    world.backend.set_egress_unsafe(false);

    // The same at the hard stop of the bandwidth budget.
    world.scheduler.set_bandwidth_stop(true);
    for purpose in [warmup, scheduled] {
        assert_eq!(
            gate.reserve(&persona(0, true), purpose).await.unwrap_err(),
            Held::Stopped("bandwidth_exhausted")
        );
    }
    drop(gate.reserve(&persona(0, true), asked).await.unwrap());
    world.scheduler.set_bandwidth_stop(false);

    drop(gate.reserve(&persona(0, true), warmup).await.unwrap());
    assert_eq!(world.scheduler.in_flight(Render::Browser), 0);
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_warm_up_visit_waits_while_its_site_is_paused_and_is_never_the_trial() {
    let mut world = World::new(2, DEFAULT_DOMAINS);
    let gate = gate(&world);
    let warmup = Purpose::Warmup {
        domain: "news.example",
    };
    settle().await;
    let until = world.now() + SignedDuration::from_mins(30);
    world.backend.put_breaker(DomainBreaker {
        state: BreakerState::Open,
        paused_until: Some(until),
        trips: 1,
        ..DomainBreaker::closed("news.example", world.now())
    });

    assert_eq!(
        gate.reserve(&persona(0, true), warmup).await.unwrap_err(),
        Held::DomainPaused { until: Some(until) }
    );
    // Another site, and a self-test, are not held by it.
    let elsewhere = Purpose::Warmup {
        domain: "blog.example",
    };
    drop(gate.reserve(&persona(0, true), elsewhere).await.unwrap());
    drop(
        gate.reserve(&persona(0, true), Purpose::Selftest { operator: false })
            .await
            .unwrap(),
    );

    // The pause is over, but whether the site stays paused is for a real
    // request to find out.
    tokio::time::sleep(Duration::from_mins(31)).await;
    assert_eq!(
        gate.reserve(&persona(0, true), warmup).await.unwrap_err(),
        Held::DomainPaused { until: None }
    );
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn what_a_warm_up_visit_found_is_settled_like_any_attempt() {
    let mut world = World::new(2, DEFAULT_DOMAINS);
    let gate = gate(&world);
    let visitor = persona(0, true);

    // A page that was served.
    let served = Navigation::Page(Box::new(page(200)));
    let judged = gate
        .judge(&visitor, "news.example", Ok(&served))
        .await
        .unwrap();
    assert_eq!(
        judged,
        Judged {
            outcome: Outcome::Ok,
            status: Some(200)
        }
    );
    let state = world.backend.domain_state(id(0), "news.example").unwrap();
    assert_eq!(state.last_outcome, Some(Outcome::Ok));
    assert_eq!(state.cooldown_until, None);
    assert_eq!(world.backend.breaker("news.example"), None);

    // A block: the persona cools for the site and its breaker counts one.
    let limited = Navigation::Page(Box::new(page(429)));
    let judged = gate
        .judge(&visitor, "news.example", Ok(&limited))
        .await
        .unwrap();
    assert_eq!(judged.outcome, Outcome::RateLimited);
    assert_eq!(judged.status, Some(429));
    let state = world.backend.domain_state(id(0), "news.example").unwrap();
    assert!(
        state
            .cooldown_until
            .is_some_and(|until| until > world.now())
    );
    assert_eq!(state.block_count_24h, 1);
    assert_eq!(
        world
            .backend
            .breaker("news.example")
            .unwrap()
            .block_count_1h,
        1
    );

    // A sidecar that did not answer says nothing about the site.
    let failed = BrowserError::Timeout {
        operation: "navigate",
    };
    let judged = gate
        .judge(&visitor, "blog.example", Err(&failed))
        .await
        .unwrap();
    assert_eq!(
        judged,
        Judged {
            outcome: Outcome::ProviderError,
            status: None
        }
    );
    let state = world.backend.domain_state(id(0), "blog.example").unwrap();
    assert_eq!(state.cooldown_until, None);
    assert_eq!(world.backend.breaker("blog.example"), None);
    world.shut_down().await;
}

/// Follow-up F85: a warm-up visit is judged on the document it captured,
/// as any page a browser reads. A page that shows nothing is still a soft
/// block; the same page without its document is judged on nothing (F86,
/// F116): no document is no empty one.
#[tokio::test(start_paused = true)]
async fn a_warm_up_visit_is_judged_on_the_document_it_captured() {
    let mut world = World::new(3, DEFAULT_DOMAINS);
    let gate = gate(&world);
    let html = |mut page: PageResult| {
        page.headers = serde_json::from_value(serde_json::json!([
            { "name": "content-type", "value": "text/html; charset=utf-8" }
        ]))
        .unwrap();
        page
    };

    // The page as a person read it, its document captured.
    let read = Navigation::Page(Box::new(html(page(200))));
    let judged = gate
        .judge(&persona(0, true), "news.example", Ok(&read))
        .await
        .unwrap();
    assert_eq!(
        judged,
        Judged {
            outcome: Outcome::Ok,
            status: Some(200)
        }
    );
    let state = world.backend.domain_state(id(0), "news.example").unwrap();
    assert_eq!(state.last_outcome, Some(Outcome::Ok));
    assert_eq!(state.cooldown_until, None);
    assert_eq!(world.backend.breaker("news.example"), None);

    // A served page whose document renders no text: a soft block.
    let mut blank = html(page(200));
    blank.dom_html =
        Some("<html><head><title>News</title></head><body><div></div></body></html>".to_owned());
    let blank = Navigation::Page(Box::new(blank));
    let judged = gate
        .judge(&persona(1, true), "blog.example", Ok(&blank))
        .await
        .unwrap();
    assert_eq!(
        judged,
        Judged {
            outcome: Outcome::SoftBlock,
            status: Some(200)
        }
    );
    let state = world.backend.domain_state(id(1), "blog.example").unwrap();
    assert_eq!(state.last_outcome, Some(Outcome::SoftBlock));
    assert_eq!(state.block_count_24h, 1);

    // The read page without its document, what every warm-up visit was
    // judged on before F85: before F86 an empty body, a soft block; now
    // nothing is judged of what was not captured.
    let mut bare = html(page(200));
    bare.dom_html = None;
    bare.raw_body = None;
    let bare = Navigation::Page(Box::new(bare));
    let judged = gate
        .judge(&persona(2, true), "shop.example", Ok(&bare))
        .await
        .unwrap();
    assert_eq!(judged.outcome, Outcome::Ok);
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_warm_up_visits_bytes_count_toward_its_site() {
    let mut world = World::new(1, DEFAULT_DOMAINS);
    let meter = Arc::new(Meter::default());
    let gate = SchedulerGate::new(
        Arc::clone(&world.scheduler),
        Arc::clone(&world.verdicts),
        Some(Arc::clone(&meter)),
    );
    settle().await;

    let permit = gate
        .reserve(
            &persona(0, true),
            Purpose::Warmup {
                domain: "news.example",
            },
        )
        .await
        .unwrap();
    meter.add(id(0), 100, 2000);
    drop(permit);
    // A self-test visits pages of the operator's choosing: nothing to
    // count them toward.
    let permit = gate
        .reserve(&persona(0, true), Purpose::Selftest { operator: true })
        .await
        .unwrap();
    meter.add(id(0), 10, 20);
    drop(permit);

    let counted = meter.drain();
    let by_domain: Vec<(&str, u64, u64)> = counted
        .iter()
        .map(|counted| {
            (
                counted.domain.as_str(),
                counted.bytes_up,
                counted.bytes_down,
            )
        })
        .collect();
    assert_eq!(
        by_domain,
        [(IDLE_DOMAIN, 10, 20), ("news.example", 100, 2000)]
    );
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn an_operators_self_test_counts_as_a_synchronous_request() {
    let mut world = World::with(
        3,
        true,
        DEFAULT_DOMAINS,
        &[("KAGE__SCHEDULER__MAX_BROWSER_SESSIONS", "2")],
    );
    let gate = gate(&world);
    // One persona is making an attempt, and a request waits for that
    // persona's browser: of the two sessions, one is in use and the other
    // is the one the waiting request will need.
    let busy = world
        .scheduler
        .acquire(world.work("a.example", Render::Browser, Priority::Sync))
        .await
        .unwrap();
    let taken = busy.dispatch().persona;
    let mut pinned = world.work("b.example", Render::Browser, Priority::Job);
    pinned.pin = Some(taken);
    let scheduler = Arc::clone(&world.scheduler);
    let waiting = tokio::spawn(async move { scheduler.acquire(pinned).await });
    settle().await;
    assert_eq!(world.scheduler.depth(Priority::Job), 1);
    let free = (0..3).find(|number| id(*number) != taken).unwrap();

    // The manager's own work comes after what waits: it leaves the
    // session alone.
    for purpose in [
        Purpose::Warmup {
            domain: "news.example",
        },
        Purpose::Selftest { operator: false },
    ] {
        assert_eq!(
            gate.reserve(&persona(free, true), purpose)
                .await
                .unwrap_err(),
            Held::NoSession
        );
    }
    // An operator's self-test does not wait behind a job.
    let permit = gate
        .reserve(&persona(free, true), Purpose::Selftest { operator: true })
        .await
        .unwrap();
    assert_eq!(world.scheduler.in_flight(Render::Browser), 2);

    drop(permit);
    busy.complete(ANSWERED);
    let granted = waiting.await.unwrap().unwrap();
    assert_eq!(granted.dispatch().persona, taken);
    granted.complete(ANSWERED);
    world.shut_down().await;
}
