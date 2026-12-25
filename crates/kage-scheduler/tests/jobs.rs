//! A fetch made for a job (spec §16.6), with a scripted executor on a
//! paused clock: what a job waits out instead of failing, the batch that
//! stays with its visitor, a stop that takes waiting work out of the queue
//! and never cuts an attempt, and a request that is taken up again after
//! the process that began it stopped.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

mod common;
#[path = "common/counted.rs"]
mod counted;

use std::time::Duration;

use common::lab::{Lab, article};
use common::{DEFAULT_DOMAINS, World, blocked, ok, server_error, timed_out};
use jiff::SignedDuration;
use kage_core::domain::{Attempt, BreakerState, Level};
use kage_core::ids::{JobId, RequestId};
use kage_core::outcome::Outcome;
use kage_core::pacing::{Distribution, PacingProfile, Uniform};
use kage_core::policy::PacingRequest;
use kage_core::schedule::planner::{Refusal, Visitors};
use kage_core::schedule::queue::Priority;
use kage_scheduler::{Deferred, FetchOrder, FetchReport, JobFetch, Stop, Synchronous};
use kage_store::repo::Lease;
use tokio::sync::watch;
use url::Url;
use uuid::Uuid;
use wiremock::matchers::path;
use wiremock::{Mock, ResponseTemplate};

fn page(url: &str) -> FetchOrder {
    FetchOrder {
        level: Level::Human,
        ..FetchOrder::get(Url::parse(url).unwrap(), Priority::Job)
    }
}

/// A stop signal that never says stop, and its sender.
fn never() -> (watch::Sender<bool>, Stop) {
    watch::channel(false)
}

fn finished(fetch: JobFetch) -> FetchReport {
    match fetch {
        JobFetch::Finished(report) => *report,
        other => panic!("the fetch did not finish: {other:?}"),
    }
}

fn deferred(fetch: JobFetch) -> Deferred {
    match fetch {
        JobFetch::Deferred(deferred) => deferred,
        other => panic!("the fetch was not deferred: {other:?}"),
    }
}

/// F497: a worker that stalled and lost its job begins no request of it, and
/// asks the site for nothing; the job's holder does.
#[tokio::test(start_paused = true)]
async fn a_worker_that_lost_its_job_begins_no_request_of_it() {
    let mut world = World::new(1, DEFAULT_DOMAINS);
    let (_keep, stop) = never();
    let taken = Lease::new(JobId::new(), Uuid::now_v7());
    let held = Lease::new(taken.job, Uuid::now_v7());
    world.backend.lose_lease(taken);
    let under = |lease| FetchOrder {
        job: Some(taken.job),
        lease: Some(lease),
        ..page("https://shop.example/1")
    };
    let request = RequestId::new();
    let lost = world
        .pipeline
        .fetch_for_job(request, under(taken), None, stop.clone())
        .await
        .unwrap_err();
    assert!(lost.is_lease_lost(), "{lost}");
    assert_eq!(world.backend.requests(), []);
    assert!(world.script.seen().is_empty());

    world.script.then(ok());
    let read = world
        .pipeline
        .fetch_for_job(request, under(held), None, stop)
        .await
        .unwrap();
    assert_eq!(finished(read).outcome, Outcome::Ok);
    assert_eq!(world.backend.requests().len(), 1);
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_job_waits_out_a_paused_domain_instead_of_failing_its_page() {
    let rules = "defaults: { breaker_threshold: 2, breaker_pause: 30m, retries: 1 }\ndomains: {}\n";
    let mut world = World::new(8, rules);
    let (_keep, stop) = never();
    world
        .script
        .then(blocked(Outcome::Forbidden, 1.0))
        .then(blocked(Outcome::Forbidden, 1.0));
    let first = finished(
        world
            .pipeline
            .fetch_for_job(
                RequestId::new(),
                page("https://wall.example/a"),
                None,
                stop.clone(),
            )
            .await
            .unwrap(),
    );
    assert_eq!(first.outcome, Outcome::Forbidden);
    let breaker = world.backend.breaker("wall.example").unwrap();
    assert_eq!(breaker.state, BreakerState::Open);

    // The next page of the job is not attempted and not failed: it is told
    // when the pause ends, its request is stored and nothing else is.
    let second = RequestId::new();
    let waiting = deferred(
        world
            .pipeline
            .fetch_for_job(second, page("https://wall.example/b"), None, stop.clone())
            .await
            .unwrap(),
    );
    assert_eq!(waiting.reason, Refusal::DomainPaused);
    assert_eq!(waiting.retry_at, breaker.paused_until);
    assert!(
        world
            .backend
            .requests()
            .iter()
            .any(|request| request.id == second)
    );
    assert!(
        world
            .backend
            .records()
            .iter()
            .all(|record| record.request_id != second)
    );
    assert_eq!(world.script.seen().len(), 2);

    // Asked again under the same request after the pause, it is the
    // breaker's trial, and it is served.
    tokio::time::sleep(Duration::from_mins(31)).await;
    let served = finished(
        world
            .pipeline
            .fetch_for_job(
                second,
                page("https://wall.example/b"),
                Some(Vec::new()),
                stop.clone(),
            )
            .await
            .unwrap(),
    );
    assert_eq!(served.request, second);
    assert_eq!(served.outcome, Outcome::Ok);
    assert_eq!(served.attempts.len(), 1);
    // Stored once, although it was begun twice.
    assert_eq!(
        world
            .backend
            .requests()
            .iter()
            .filter(|request| request.id == second)
            .count(),
        1
    );
    assert_eq!(
        world.backend.breaker("wall.example").unwrap().state,
        BreakerState::Closed
    );

    // While egress is unsafe a job waits too, and is not told for how long.
    world.backend.set_egress_unsafe(true);
    let held = deferred(
        world
            .pipeline
            .fetch_for_job(
                RequestId::new(),
                page("https://open.example/a"),
                None,
                stop.clone(),
            )
            .await
            .unwrap(),
    );
    assert_eq!((held.reason, held.retry_at), (Refusal::EgressUnsafe, None));
    world.backend.set_egress_unsafe(false);
    world.scheduler.set_bandwidth_stop(true);
    let held = deferred(
        world
            .pipeline
            .fetch_for_job(
                RequestId::new(),
                page("https://open.example/a"),
                None,
                stop.clone(),
            )
            .await
            .unwrap(),
    );
    assert_eq!(held.reason, Refusal::BandwidthExhausted);
    world.scheduler.set_bandwidth_stop(false);

    // What no waiting changes is an answer, as for any fetch: nobody here
    // has a firefox.
    let impossible = FetchOrder {
        engines: vec![kage_core::domain::Engine::Firefox],
        ..page("https://open.example/b")
    };
    let refused = finished(
        world
            .pipeline
            .fetch_for_job(RequestId::new(), impossible, None, stop)
            .await
            .unwrap(),
    );
    assert_eq!(refused.outcome, Outcome::ProviderError);
    assert_eq!(refused.reason.as_deref(), Some("no_persona"));
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_batch_stays_with_its_visitor_and_is_told_when_it_is_back() {
    let mut world = World::with(8, false, DEFAULT_DOMAINS, &[]);
    let (_keep, stop) = never();
    world.script.takes(Duration::from_secs(20));
    let mut visitors = Visitors {
        known: Vec::new(),
        max: 1,
    };
    let patience = Duration::from_mins(5);
    let mut pages = 0;
    let mut waits = Vec::new();

    // Forty pages of one site, one at a time, as the job worker asks.
    while pages < 40 {
        let order = FetchOrder {
            visitors: Some(visitors.clone()),
            patience: Some(patience),
            ..page(&format!("https://shop.example/{pages}"))
        };
        match world
            .pipeline
            .fetch_for_job(RequestId::new(), order, None, stop.clone())
            .await
            .unwrap()
        {
            JobFetch::Finished(report) => {
                assert_eq!(report.outcome, Outcome::Ok);
                visitors.known = vec![report.persona.as_ref().unwrap().id];
                pages += 1;
            }
            JobFetch::Deferred(wait) => {
                // Its visitor is on a long break: nobody is sent in its
                // place, and the job is told when the visitor is back.
                assert_eq!(wait.reason, Refusal::NoPersona);
                let back = wait.retry_at.unwrap();
                assert!(back > world.now() + SignedDuration::try_from(patience).unwrap());
                waits.push(back - world.now());
                tokio::time::sleep(Duration::try_from(back - world.now()).unwrap()).await;
            }
            JobFetch::Stopped => panic!("nothing said stop"),
        }
    }

    // One address read all forty, in more than one sitting.
    let readers: std::collections::BTreeSet<_> = world.script.personas().into_iter().collect();
    assert_eq!(readers.len(), 1);
    assert_ne!(waits, Vec::new());
    assert!(
        waits
            .iter()
            .all(|wait| *wait < SignedDuration::from_hours(6))
    );

    // Blocked, it is no longer waited for: another persona retries the
    // page (D38) and is the visitor from then on.
    world.script.then(blocked(Outcome::Forbidden, 1.0));
    tokio::time::sleep(Duration::from_hours(3)).await;
    let first = visitors.known[0];
    let order = FetchOrder {
        visitors: Some(visitors.clone()),
        patience: Some(patience),
        ..page("https://shop.example/blocked")
    };
    let report = finished(
        world
            .pipeline
            .fetch_for_job(RequestId::new(), order, None, stop.clone())
            .await
            .unwrap(),
    );
    assert_eq!(report.outcome, Outcome::Ok);
    assert_eq!(report.attempts.len(), 2);
    assert_eq!(report.attempts[0].persona_id, Some(first));
    let second = report.persona.as_ref().unwrap().id;
    assert_ne!(second, first);
    // The next page names both; the one that cools does not count, so the
    // batch has its one visitor and stays with it.
    let order = FetchOrder {
        visitors: Some(Visitors {
            known: vec![first, second],
            max: 1,
        }),
        patience: Some(Duration::from_hours(2)),
        ..page("https://shop.example/next")
    };
    let report = finished(
        world
            .pipeline
            .fetch_for_job(RequestId::new(), order, None, stop)
            .await
            .unwrap(),
    );
    assert_eq!(report.persona.as_ref().unwrap().id, second);
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_stop_takes_waiting_work_out_of_the_queue_and_never_cuts_an_attempt() {
    // One persona: the second page has to wait for the first.
    let mut world = World::with(1, false, DEFAULT_DOMAINS, &[]);
    world.script.takes(Duration::from_secs(30));
    let (stopper, stop) = never();
    let first = RequestId::new();
    let second = RequestId::new();
    let running = {
        let pipeline = world.pipeline.clone();
        let stop = stop.clone();
        tokio::spawn(async move {
            pipeline
                .fetch_for_job(first, page("https://shop.example/1"), None, stop)
                .await
        })
    };
    tokio::time::sleep(Duration::from_secs(5)).await;
    let waiting = {
        let pipeline = world.pipeline.clone();
        let stop = stop.clone();
        tokio::spawn(async move {
            pipeline
                .fetch_for_job(second, page("https://shop.example/2"), None, stop)
                .await
        })
    };
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(world.scheduler.depth(Priority::Job), 1);

    stopper.send(true).unwrap();

    // The page that waited is out of the queue at once, with nothing
    // concluded; the page in flight finishes and is stored.
    assert!(matches!(waiting.await.unwrap().unwrap(), JobFetch::Stopped));
    assert_eq!(world.scheduler.depth(Priority::Job), 0);
    let report = finished(running.await.unwrap().unwrap());
    assert_eq!(report.outcome, Outcome::Ok);
    assert_eq!(world.script.seen().len(), 1);
    let records = world.backend.records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].request_id, first);

    // What was stopped is ended by its job: a result that says why.
    let ended = world
        .pipeline
        .abandon(
            second,
            page("https://shop.example/2"),
            Vec::new(),
            "cancelled",
            Lease::new(JobId::new(), Uuid::now_v7()),
        )
        .await
        .unwrap();
    assert_eq!(ended.request, second);
    assert_eq!(ended.outcome, Outcome::ProviderError);
    assert_eq!(ended.reason.as_deref(), Some("cancelled"));
    assert_eq!(ended.attempts, []);
    let stored = world.backend.records();
    assert_eq!(stored.len(), 2);
    assert_eq!(stored[1].reason.as_deref(), Some("cancelled"));

    // QA round four F249, review of #113: a worker that lost its job ends
    // none of the job's requests; the holder does.
    let third = RequestId::new();
    let taken = Lease::new(JobId::new(), Uuid::now_v7());
    world.backend.lose_lease(taken);
    let lost = world
        .pipeline
        .abandon(
            third,
            page("https://shop.example/4"),
            Vec::new(),
            "cancelled",
            taken,
        )
        .await
        .unwrap_err();
    assert!(lost.is_lease_lost(), "{lost}");
    assert_eq!(world.backend.records().len(), 2);
    let held = Lease::new(taken.job, Uuid::now_v7());
    let ended = world
        .pipeline
        .abandon(
            third,
            page("https://shop.example/4"),
            Vec::new(),
            "cancelled",
            held,
        )
        .await
        .unwrap();
    assert_eq!(ended.request, third);
    assert_eq!(world.backend.records().len(), 3);

    // A signal whose sender is gone never stops anything.
    let (gone, stop) = never();
    drop(gone);
    let report = finished(
        world
            .pipeline
            .fetch_for_job(RequestId::new(), page("https://shop.example/3"), None, stop)
            .await
            .unwrap(),
    );
    assert_eq!(report.outcome, Outcome::Ok);
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_request_that_is_taken_up_again_keeps_its_attempts_and_its_budget() {
    let mut world = World::with(6, false, DEFAULT_DOMAINS, &[]);
    let (_keep, stop) = never();
    let request = RequestId::new();
    // Before the stop: the first persona was blocked, the retry's attempt
    // never came back (the process went away with it).
    world.script.then(blocked(Outcome::Forbidden, 1.0));
    let before = {
        let order = FetchOrder {
            max_retries: Some(0),
            ..page("https://shop.example/a")
        };
        finished(
            world
                .pipeline
                .fetch_for_job(request, order, None, stop.clone())
                .await
                .unwrap(),
        )
    };
    assert_eq!(before.attempts.len(), 1);
    let blocked_persona = before.attempts[0].persona_id;
    let mut earlier = world.backend.attempts();
    assert_eq!(earlier.len(), 1);
    // It was not the last one: the process went away before its retry.
    earlier[0].is_final = false;

    // Taken up again with the policy's two retries: two attempts are left,
    // by other personas, numbered on, and the first one's block still
    // keeps its network away.
    world.script.then(timed_out());
    let after = finished(
        world
            .pipeline
            .fetch_for_job(
                request,
                page("https://shop.example/a"),
                Some(earlier.clone()),
                stop.clone(),
            )
            .await
            .unwrap(),
    );
    assert_eq!(after.request, request);
    assert_eq!(after.outcome, Outcome::Ok);
    assert_eq!(
        after
            .attempts
            .iter()
            .map(|attempt| attempt.n)
            .collect::<Vec<_>>(),
        [1, 2, 3]
    );
    assert_eq!(after.attempts[0], earlier[0]);
    let later: Vec<_> = after.attempts[1..]
        .iter()
        .map(|attempt| attempt.persona_id)
        .collect();
    assert!(!later.contains(&blocked_persona));
    assert_ne!(later[0], later[1]);
    assert_eq!(world.backend.attempts().len(), 3);

    // A request whose budget was used up before the stop ends with what
    // its last attempt reached, without another.
    let spent = RequestId::new();
    let seen = world.script.seen().len();
    let mut last = earlier[0].clone();
    last.request_id = spent;
    let order = FetchOrder {
        max_retries: Some(0),
        ..page("https://shop.example/b")
    };
    let ended = finished(
        world
            .pipeline
            .fetch_for_job(spent, order, Some(vec![last.clone()]), stop)
            .await
            .unwrap(),
    );
    assert_eq!(ended.outcome, Outcome::Forbidden);
    assert_eq!(ended.attempts, [last.clone()]);
    assert_eq!(world.script.seen().len(), seen);
    let record = world
        .backend
        .records()
        .into_iter()
        .find(|record| record.request_id == spent)
        .unwrap();
    assert_eq!(record.status, last.status);
    assert_eq!(record.block, last.block);

    // Review of #113: one whose last attempt read the page, and whose
    // result was never written (the process went away between them), has
    // no page to show: it is no success, and is not asked again.
    let unwritten = RequestId::new();
    let read = Attempt {
        request_id: unwritten,
        outcome: Outcome::Ok,
        status: Some(200),
        block: None,
        ..earlier[0].clone()
    };
    let order = FetchOrder {
        max_retries: Some(0),
        ..page("https://shop.example/c")
    };
    let ended = finished(
        world
            .pipeline
            .fetch_for_job(unwritten, order, Some(vec![read.clone()]), never().1)
            .await
            .unwrap(),
    );
    assert_eq!(ended.outcome, Outcome::ProviderError);
    assert_eq!(ended.reason.as_deref(), Some("interrupted"));
    assert_eq!(ended.attempts, [read]);
    assert_eq!(world.script.seen().len(), seen);
    let record = world
        .backend
        .records()
        .into_iter()
        .find(|record| record.request_id == unwritten)
        .unwrap();
    assert_eq!(record.status, None);
    world.shut_down().await;
}

/// F455: the server went away between a page's attempt and its result. One
/// that failed for good is not asked for again, though it has retries left; one
/// that was read is, as nobody has what was read.
#[tokio::test(start_paused = true)]
async fn a_page_that_failed_for_good_is_not_asked_for_again_after_a_restart() {
    let mut world = World::with(6, false, DEFAULT_DOMAINS, &[]);
    let mut wall = blocked(Outcome::SoftBlock, 1.0);
    wall.classification.retryable = false;
    world.script.then(wall);
    let made = world.pipeline.fetch(page("https://shop.example/a")).await;
    let made = made.unwrap();
    assert_eq!(made.outcome, Outcome::SoftBlock);
    assert_eq!(made.attempts.len(), 1);
    assert!(made.attempts[0].is_final);

    let mut seen = world.script.seen().len();
    let read = Attempt {
        outcome: Outcome::Ok,
        block: None,
        status: Some(200),
        ..made.attempts[0].clone()
    };
    for (attempt, ends, asked) in [
        (made.attempts[0].clone(), Outcome::SoftBlock, 0),
        (read, Outcome::Ok, 1),
    ] {
        let request = RequestId::new();
        let earlier = Attempt {
            request_id: request,
            ..attempt
        };
        let order = page("https://shop.example/a");
        let again = world
            .pipeline
            .fetch_for_job(request, order, Some(vec![earlier]), never().1)
            .await
            .unwrap();
        let again = finished(again);
        assert_eq!(again.outcome, ends, "{:?}", again.reason);
        seen += asked;
        assert_eq!(world.script.seen().len(), seen, "{ends:?}");
    }
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_synchronous_fetch_that_outlasted_its_wall_time_waits_like_a_job() {
    // One persona, so that the retry after its block has nobody to go to
    // until the breaker says when.
    let rules = "defaults: { breaker_threshold: 1, breaker_pause: 30m, retries: 1 }\ndomains: {}\n";
    let mut world = World::with(2, false, rules, &[]);
    world.script.takes(Duration::from_secs(200));
    world.script.then(blocked(Outcome::Forbidden, 1.0));
    let order = FetchOrder {
        level: Level::Human,
        ..FetchOrder::get(
            Url::parse("https://wall.example/a").unwrap(),
            Priority::Sync,
        )
    };

    let Synchronous::Overflowed(running) = world.pipeline.fetch_sync(order).await.unwrap() else {
        panic!("a fetch of 200 s outlasts the wall time");
    };
    let request = running.request;

    // Its first attempt is blocked and opens the breaker; the retry is
    // not answered with an error any more: the fetch is a job's now, and
    // a job waits out a paused domain.
    let waiting = deferred(running.wait().await.unwrap());
    assert_eq!(waiting.reason, Refusal::DomainPaused);
    let breaker = world.backend.breaker("wall.example").unwrap();
    assert_eq!(waiting.retry_at, breaker.paused_until);
    assert_eq!(world.backend.attempts().len(), 1);
    assert!(
        world
            .backend
            .records()
            .iter()
            .all(|record| record.request_id != request)
    );

    // Whoever carries it on takes it up again under its request, with
    // the blocked attempt in the record.
    tokio::time::sleep(Duration::from_mins(31)).await;
    world.script.takes(Duration::from_secs(20));
    let (_keep, stop) = never();
    let report = finished(
        world
            .pipeline
            .fetch_for_job(
                request,
                page("https://wall.example/a"),
                Some(world.backend.attempts()),
                stop,
            )
            .await
            .unwrap(),
    );
    assert_eq!(report.request, request);
    assert_eq!(report.outcome, Outcome::Ok);
    assert_eq!(report.attempts.len(), 2);

    // A server that stops while such a fetch waits for a persona defers
    // it too, instead of storing an error nobody asked for.
    world.script.takes(Duration::from_secs(400));
    let busy = FetchOrder {
        pin: Some(common::id(0)),
        ..FetchOrder::get(
            Url::parse("https://slow.example/a").unwrap(),
            Priority::Sync,
        )
    };
    let holder = {
        let pipeline = world.pipeline.clone();
        tokio::spawn(async move { pipeline.fetch(busy).await })
    };
    tokio::time::sleep(Duration::from_secs(5)).await;
    let behind = FetchOrder {
        pin: Some(common::id(0)),
        ..FetchOrder::get(
            Url::parse("https://slow.example/b").unwrap(),
            Priority::Sync,
        )
    };
    let Synchronous::Overflowed(running) = world.pipeline.fetch_sync(behind).await.unwrap() else {
        panic!("it waits for its persona past the wall time");
    };
    let second = running.request;
    world.shut_down().await;
    let stopped = deferred(running.wait().await.unwrap());
    assert_eq!(
        (stopped.reason, stopped.retry_at),
        (Refusal::ShuttingDown, None)
    );
    assert!(
        world
            .backend
            .records()
            .iter()
            .all(|record| record.request_id != second)
    );
    holder.abort();
}

#[tokio::test(start_paused = true)]
async fn a_job_waits_out_an_outage_of_the_pool_instead_of_failing_its_page() {
    // F107 (sched-04): every proxy is in backoff, every persona cools for
    // it. That says nothing about the page: a job's fetch is deferred with
    // the moment to ask again, never failed.
    let mut world = World::with(3, false, DEFAULT_DOMAINS, &[]);
    for number in 0..3 {
        world.backend.put_persona(
            common::persona(number, false),
            false,
            common::network(number),
        );
    }
    let (_keep, stop) = never();
    let request = RequestId::new();
    let asked = world.now();
    let waiting = deferred(
        world
            .pipeline
            .fetch_for_job(request, page("https://shop.example/1"), None, stop.clone())
            .await
            .unwrap(),
    );
    assert_eq!(waiting.reason, Refusal::NoPersona);
    // Nobody may read any page of the site: it waits with them (F240).
    assert!(!waiting.alone);
    let again = waiting.retry_at.unwrap();
    assert!(
        again - asked <= SignedDuration::from_mins(1) && again > asked,
        "{again}"
    );
    assert_eq!(world.backend.records().len(), 0);

    // A caller who waits for the page is answered, and told when to ask
    // again.
    let answered = world
        .pipeline
        .fetch(FetchOrder {
            level: Level::Human,
            ..FetchOrder::get(
                Url::parse("https://shop.example/2").unwrap(),
                Priority::Sync,
            )
        })
        .await
        .unwrap();
    assert_eq!(answered.outcome, Outcome::ProviderError);
    assert_eq!(answered.reason.as_deref(), Some("no_persona"));
    assert!(answered.retry_at.is_some());

    // The proxies are back: the job's page is fetched under its request.
    for number in 0..3 {
        world.backend.put_persona(
            common::persona(number, false),
            true,
            common::network(number),
        );
    }
    tokio::time::sleep(Duration::from_mins(1)).await;
    let report = finished(
        world
            .pipeline
            .fetch_for_job(
                request,
                page("https://shop.example/1"),
                Some(Vec::new()),
                stop,
            )
            .await
            .unwrap(),
    );
    assert_eq!(report.request, request);
    assert_eq!(report.outcome, Outcome::Ok);
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_cancel_reaches_a_fetch_carried_on_as_a_job_while_it_waits() {
    // F109 (sched-07): one persona, busy with a long page; the second
    // fetch waits for it past the wall time and is carried on. The job's
    // cancel takes it out of the queue at once: the site is asked for
    // nothing more.
    let mut world = World::with(1, false, DEFAULT_DOMAINS, &[]);
    world.script.takes(Duration::from_secs(400));
    let holder = {
        let pipeline = world.pipeline.clone();
        tokio::spawn(async move {
            pipeline
                .fetch(FetchOrder {
                    level: Level::Human,
                    ..FetchOrder::get(
                        Url::parse("https://slow.example/a").unwrap(),
                        Priority::Sync,
                    )
                })
                .await
        })
    };
    tokio::time::sleep(Duration::from_secs(5)).await;
    let behind = FetchOrder {
        level: Level::Human,
        ..FetchOrder::get(
            Url::parse("https://slow.example/b").unwrap(),
            Priority::Sync,
        )
    };
    let Synchronous::Overflowed(running) = world.pipeline.fetch_sync(behind).await.unwrap() else {
        panic!("it waits for the persona past the wall time");
    };
    // It waits as a job's from now on: no synchronous request's place
    // before the jobs (F130).
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(world.scheduler.depth(Priority::Sync), 0);
    assert_eq!(world.scheduler.depth(Priority::Job), 1);
    let request = running.request;

    running.canceller().cancel();
    let stopped = running.wait().await.unwrap();
    assert!(matches!(stopped, JobFetch::Stopped), "{stopped:?}");
    assert_eq!(world.scheduler.depth(Priority::Sync), 0);
    assert_eq!(world.scheduler.depth(Priority::Job), 0);
    assert_eq!(world.script.urls(), ["https://slow.example/a"]);
    // Nothing is concluded: the job ends the request with its item.
    assert!(
        world
            .backend
            .records()
            .iter()
            .all(|record| record.request_id != request)
    );
    holder.abort();
    world.shut_down().await;
}

/// A synchronous fetch at level 2 of `url`.
fn sync_page(url: &str) -> FetchOrder {
    FetchOrder {
        level: Level::Human,
        ..FetchOrder::get(Url::parse(url).unwrap(), Priority::Sync)
    }
}

#[tokio::test(start_paused = true)]
async fn a_synchronous_fetch_whose_caller_hangs_up_leaves_the_queue() {
    // F128 (sched-02): one persona, busy with a long page. A second fetch
    // waits for it, and its caller hangs up within the wall time: the
    // work leaves the queue at once, nothing is asked of the site for it,
    // and its request ends `cancelled`. It used to be asked for long
    // after its client had gone, past the key's `max_concurrent`.
    let mut world = World::with(1, false, DEFAULT_DOMAINS, &[]);
    world.script.takes(Duration::from_secs(60));
    let holder = {
        let pipeline = world.pipeline.clone();
        tokio::spawn(async move { pipeline.fetch(sync_page("https://slow.example/a")).await })
    };
    tokio::time::sleep(Duration::from_secs(5)).await;
    let behind = world
        .pipeline
        .fetch_sync(sync_page("https://slow.example/b"));
    // The caller gives up after ten seconds: the future is dropped.
    assert!(
        tokio::time::timeout(Duration::from_secs(10), behind)
            .await
            .is_err()
    );
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(world.scheduler.depth(Priority::Sync), 0);
    assert_eq!(world.scheduler.depth(Priority::Job), 0);
    let ended: Vec<_> = world
        .backend
        .records()
        .into_iter()
        .filter(|record| record.reason.as_deref() == Some("cancelled"))
        .collect();
    assert_eq!(ended.len(), 1, "{ended:?}");
    assert_eq!(ended[0].outcome, Outcome::ProviderError);
    assert!(
        world
            .backend
            .attempts()
            .iter()
            .all(|attempt| attempt.request_id != ended[0].request_id)
    );

    // The page under way is finished, and nothing follows it.
    let first = holder.await.unwrap().unwrap();
    assert_eq!(first.outcome, Outcome::Ok);
    tokio::time::sleep(Duration::from_mins(5)).await;
    assert_eq!(world.script.urls(), ["https://slow.example/a"]);

    // A caller that hangs up while its page is being fetched does not cut
    // it: the page ends with what the site said.
    world.script.takes(Duration::from_secs(30));
    let reading = world
        .pipeline
        .fetch_sync(sync_page("https://slow.example/c"));
    assert!(
        tokio::time::timeout(Duration::from_secs(10), reading)
            .await
            .is_err()
    );
    tokio::time::sleep(Duration::from_mins(1)).await;
    assert_eq!(
        world.script.urls(),
        ["https://slow.example/a", "https://slow.example/c"]
    );
    let kept = world
        .backend
        .records()
        .into_iter()
        .filter(|record| record.outcome == Outcome::Ok)
        .count();
    assert_eq!(kept, 2);
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_carried_fetch_nobody_can_serve_within_a_jobs_patience_is_told_when() {
    // F130 (sched-08): every persona sleeps for hours yet, on a site that
    // is read by day only. A synchronous fetch waits its wall time and is
    // carried on as a job; as a job's page it is told when somebody can
    // read it, so that its job says `paused` with the reason and the
    // moment, instead of `running` for as long as it waits. (Personas that
    // cool, or have read their day, are told of at once: F285.)
    let rules = "defaults: { active_hours: enforce }\ndomains: {}\n";
    let mut world = World::with(2, false, rules, &[]);
    // From noon in Berlin to three in the night.
    tokio::time::sleep(Duration::from_hours(15)).await;
    let asked = world.now();
    let Synchronous::Overflowed(running) = world
        .pipeline
        .fetch_sync(sync_page("https://cool.example/a"))
        .await
        .unwrap()
    else {
        panic!("nobody can read it within the wall time");
    };
    let waiting = tokio::time::timeout(Duration::from_secs(60), running.wait())
        .await
        .expect("a carried fetch is told when instead of waiting for hours")
        .unwrap();
    let waiting = deferred(waiting);
    assert_eq!(waiting.reason, Refusal::NoPersona);
    assert!(!waiting.alone);
    let up = waiting.retry_at.unwrap() - asked;
    assert!(
        up > SignedDuration::from_hours(1) && up < SignedDuration::from_hours(12),
        "{up}"
    );
    assert_eq!(world.scheduler.depth(Priority::Sync), 0);
    assert_eq!(world.scheduler.depth(Priority::Job), 0);
    assert_eq!(world.script.urls(), Vec::<String>::new());
    world.shut_down().await;
}

/// F285: the end of its caller's wait is nothing to a fetch that is carried
/// on as a job: it waits for a persona that comes to cool only then.
#[tokio::test(start_paused = true)]
async fn a_carried_fetch_waits_out_a_short_cooling_like_a_jobs_page() {
    let mut world = World::with(1, false, DEFAULT_DOMAINS, &[]);
    let asked = world.now();
    world.script.takes(Duration::from_secs(200));
    let busy = {
        let pipeline = world.pipeline.clone();
        let order = sync_page("https://slow.example/a");
        tokio::spawn(async move { pipeline.fetch(order).await })
    };
    tokio::time::sleep(Duration::from_secs(1)).await;
    let answer = world
        .pipeline
        .fetch_sync(sync_page("https://cool.example/a"));
    let Synchronous::Overflowed(running) = answer.await.unwrap() else {
        panic!("its persona is busy past the wall time");
    };
    let back = asked + SignedDuration::from_mins(5);
    world
        .backend
        .with_domain_state(common::id(0), "cool.example", |state| {
            state.cooldown_until = Some(back);
        });
    world.script.takes(Duration::from_secs(1));
    let report = finished(running.wait().await.unwrap());
    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    assert!(report.attempts[0].started_at >= back);
    busy.await.unwrap().unwrap();
    world.shut_down().await;
}

/// The shipped `fast` profile with one seat on the domain and a gap of
/// `gap_ms`, as a request asks for it.
fn one_seat(world: &World, gap_ms: f64) -> PacingRequest {
    let fast = *world.policies.current().pacing.require("fast").unwrap();
    PacingRequest::Custom(PacingProfile {
        gap_ms: Distribution::Uniform(Uniform {
            min: gap_ms,
            max: gap_ms,
        }),
        domain_concurrency: 1,
        ..fast
    })
}

#[tokio::test(start_paused = true)]
async fn a_retry_that_may_not_have_the_sites_visitor_waits_by_itself() {
    // F240 (sched-03): one seat on the site. Its first page fails on its
    // visitor with a server error; the retry may not have that persona,
    // and there is no room for another while the visit lasts (ten minutes
    // after its page, past a job's five minutes of patience). It is told
    // when the visit ends, as one that waits by itself: the site's next
    // page is the visitor's at once.
    let mut world = World::with(2, false, DEFAULT_DOMAINS, &[]);
    world.script.then(server_error(503)).then(ok());
    let (_keep, stop) = never();
    let pacing = one_seat(&world, 1000.0);
    let order = |url: &str| FetchOrder {
        pacing: Some(pacing.clone()),
        max_retries: Some(1),
        patience: Some(Duration::from_mins(5)),
        ..page(url)
    };
    let asked = world.now();
    let first = RequestId::new();
    let waiting = deferred(
        world
            .pipeline
            .fetch_for_job(first, order("https://one.example/1"), None, stop.clone())
            .await
            .unwrap(),
    );
    assert_eq!(waiting.reason, Refusal::NoPersona);
    assert!(waiting.alone);
    let until = waiting.retry_at.unwrap();
    assert!(until - asked >= SignedDuration::from_mins(10), "{until}");
    let tried = world.script.personas();
    assert_eq!(tried.len(), 1);

    let next = finished(
        world
            .pipeline
            .fetch_for_job(
                RequestId::new(),
                order("https://one.example/2"),
                None,
                stop.clone(),
            )
            .await
            .unwrap(),
    );
    assert_eq!(next.outcome, Outcome::Ok, "{:?}", next.reason);
    assert_eq!(next.attempts.len(), 1);
    assert_eq!(next.attempts[0].persona_id, Some(tried[0]));
    assert!(world.now() - asked < SignedDuration::from_mins(1));
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_pinned_retry_that_finds_no_persona_waits_with_its_site() {
    // Review of #109: a session's page has its one persona, retry or not;
    // it excludes nobody, so a retry of it that finds no persona waits for
    // that persona as the session's every page does, never by itself.
    // Here the persona's day on the site is over after the first attempt.
    let mut world = World::with(2, false, DEFAULT_DOMAINS, &[]);
    world.script.then(server_error(503)).then(ok());
    let (_keep, stop) = never();
    let PacingRequest::Custom(profile) = one_seat(&world, 1000.0) else {
        panic!("a custom profile");
    };
    let order = FetchOrder {
        pacing: Some(PacingRequest::Custom(PacingProfile {
            daily_cap_per_persona_per_domain: 1,
            ..profile
        })),
        max_retries: Some(1),
        patience: Some(Duration::from_mins(5)),
        pin: Some(common::id(0)),
        ..page("https://one.example/1")
    };
    let waiting = deferred(
        world
            .pipeline
            .fetch_for_job(RequestId::new(), order, None, stop)
            .await
            .unwrap(),
    );
    assert_eq!(waiting.reason, Refusal::NoPersona);
    assert!(!waiting.alone);
    assert_eq!(world.script.personas(), [common::id(0)]);
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_refusal_of_a_jobs_page_is_counted_once_however_often_it_waits() {
    // F67, the review of #123: a page put off is counted when it first is,
    // not each time it is taken up again.
    let counted = counted::Counted::default();
    let _recording = metrics::set_default_local_recorder(&counted);
    let refusals = || counted.all("kage_scheduler_refusals_total");
    let mut world = World::with(3, false, DEFAULT_DOMAINS, &[]);
    for number in 0..3 {
        world.backend.put_persona(
            common::persona(number, false),
            false,
            common::network(number),
        );
    }
    let (_keep, stop) = never();
    let request = RequestId::new();
    let first = deferred(
        world
            .pipeline
            .fetch_for_job(request, page("https://shop.example/1"), None, stop.clone())
            .await
            .unwrap(),
    );
    assert_eq!(first.reason, Refusal::NoPersona);
    assert_eq!(
        counted.of("kage_scheduler_refusals_total{reason=\"no_persona\"}"),
        1
    );
    for _ in 0..3 {
        tokio::time::sleep(Duration::from_mins(1)).await;
        let again = deferred(
            world
                .pipeline
                .fetch_for_job(
                    request,
                    page("https://shop.example/1"),
                    Some(Vec::new()),
                    stop.clone(),
                )
                .await
                .unwrap(),
        );
        assert_eq!(again.reason, Refusal::NoPersona);
    }
    assert_eq!(refusals(), 1);
    // Another request is another refusal.
    let answered = world
        .pipeline
        .fetch(FetchOrder {
            level: Level::Human,
            ..FetchOrder::get(
                Url::parse("https://shop.example/2").unwrap(),
                Priority::Sync,
            )
        })
        .await
        .unwrap();
    assert_eq!(answered.reason.as_deref(), Some("no_persona"));
    assert_eq!(refusals(), 2);
    world.shut_down().await;
}

/// F268: an attempt whose record is refused was made all the same, and is
/// counted: that of a worker whose job another claim took meanwhile meets
/// the other's record of the request's attempt.
#[tokio::test]
async fn an_attempt_whose_record_is_refused_is_counted() {
    let counted = counted::Counted::default();
    let _recording = metrics::set_default_local_recorder(&counted);
    let fast = "defaults: { pacing: fast, active_hours: ignore }\ndomains: {}\n";
    let mut lab = Box::pin(Lab::start(2, 149, fast)).await;
    Mock::given(path("/page"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(article("A page"), "text/html"))
        .mount(&lab.site)
        .await;
    let (_keep, stop) = never();
    for level in [Level::Plain, Level::Emulated] {
        let before = counted.all("kage_attempts_total");
        let made = || counted.all("kage_attempts_total") - before;
        let request = RequestId::new();
        let order = || FetchOrder {
            level,
            ..FetchOrder::get(Lab::url("/page"), Priority::Job)
        };
        let first = Box::pin(
            lab.pipeline
                .fetch_for_job(request, order(), None, stop.clone()),
        )
        .await
        .unwrap();
        assert_eq!(finished(first).attempts.len(), 1, "{level:?}");
        assert_eq!(made(), 1, "{level:?}");
        // Another worker took the request up before that attempt was
        // written down: its own first attempt is the request's too.
        let second =
            Box::pin(
                lab.pipeline
                    .fetch_for_job(request, order(), Some(Vec::new()), stop.clone()),
            )
            .await;
        assert!(second.is_err(), "{level:?}: {second:?}");
        assert_eq!(made(), 2, "{level:?}: the attempt is missing");
    }
    lab.shut_down().await;
}

/// F427: whoever carried the fetch on is gone. Its job is taken up again, so
/// the fetch does not go on beside that.
#[tokio::test(start_paused = true)]
async fn a_fetch_nobody_waits_for_any_more_is_cut() {
    let mut world = World::with(1, false, DEFAULT_DOMAINS, &[]);
    world.script.takes(Duration::from_secs(200));
    let order = FetchOrder {
        level: Level::Human,
        ..FetchOrder::get(
            Url::parse("https://slow.example/a").unwrap(),
            Priority::Sync,
        )
    };
    let Synchronous::Overflowed(running) = world.pipeline.fetch_sync(order).await.unwrap() else {
        panic!("a fetch of 200 s outlasts the wall time");
    };
    let given_up = tokio::time::timeout(Duration::from_secs(1), running.wait()).await;
    assert!(given_up.is_err());
    tokio::time::sleep(Duration::from_mins(10)).await;
    assert_eq!(world.backend.attempts(), Vec::new());
    world.shut_down().await;
}
