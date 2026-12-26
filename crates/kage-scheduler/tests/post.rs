//! A `POST` is sent once unless its caller says how often (F628), with a
//! scripted executor on a paused clock: what ends it, and what it ends with
//! when the process that sent it was gone before it could say so.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::time::Duration;

use common::lab::FAST;
use common::{DEFAULT_DOMAINS, World, blocked, server_error, timed_out};
use kage_core::domain::{Attempt, Level};
use kage_core::ids::RequestId;
use kage_core::outcome::Outcome;
use kage_core::schedule::politeness::Courtesy;
use kage_core::schedule::queue::Priority;
use kage_scheduler::{AttemptOutput, Backend as _, FetchOrder, FetchReport, JobFetch};
use tokio::sync::watch;
use url::Url;

const FORM: &str = "https://shop.example/order";

/// The levels at which there is a `POST`.
const LEVELS: [Level; 2] = [Level::Plain, Level::Emulated];

/// What an attempt comes to, made anew for each.
type Comes = fn() -> AttemptOutput;

const NOT_REPEATED: Option<&str> = Some("post_not_repeated");

fn get(level: Level) -> FetchOrder {
    FetchOrder {
        level,
        ..FetchOrder::get(Url::parse(FORM).unwrap(), Priority::Job)
    }
}

fn post(level: Level, max_retries: Option<u32>) -> FetchOrder {
    FetchOrder {
        method: http::Method::POST,
        body: Some("a=1".into()),
        max_retries,
        ..get(level)
    }
}

/// An attempt that failed for `reason` before the site had a say.
fn failed(reason: &str) -> AttemptOutput {
    AttemptOutput::failed(Outcome::ProviderError, reason, Courtesy::NotTheSite)
}

/// How often the site was asked for the form.
fn asked(world: &World) -> usize {
    let page = |url: &Url| url.as_str() == FORM;
    let personas = world.script.seen();
    let plain = world.script.plain_seen();
    personas.iter().filter(|seen| page(&seen.job.url)).count()
        + plain.iter().filter(|seen| page(&seen.job.url)).count()
}

/// What `order` comes to where the first attempt comes to `first` and any
/// other reads the page, and how often the site was asked.
async fn after(first: AttemptOutput, order: FetchOrder) -> (FetchReport, usize) {
    let mut world = World::new(4, DEFAULT_DOMAINS);
    if order.level == Level::Plain {
        world.script.then_plain(first);
    } else {
        world.script.then(first);
    }
    let report = Box::pin(world.pipeline.fetch(order)).await.unwrap();
    let asked = asked(&world);
    world.shut_down().await;
    (report, asked)
}

/// Whatever a `GET` is tried again after ends a `POST` whose caller gave no
/// number: with that outcome, and why it is not repeated. A number is obeyed
/// as it is.
#[tokio::test(start_paused = true)]
async fn a_post_is_sent_once_unless_its_caller_says_how_often() {
    let refused: Comes = || blocked(Outcome::RateLimited, 1.0);
    let failures: [(Option<Level>, Comes); 5] = [
        (None, timed_out),
        (None, || server_error(503)),
        (None, || failed("proxy_failed")),
        // It was sent, and led to a site whose own exit is away.
        (Some(Level::Plain), || failed("hop_exit_unavailable")),
        (Some(Level::Emulated), refused),
    ];
    for (only, failure) in failures {
        for level in LEVELS {
            if only.is_some_and(|only| only != level) {
                continue;
            }
            let came_to = failure();
            let what = format!("{level:?}: {:?} {:?}", came_to.outcome(), came_to.reason);

            let (once, times) = after(failure(), post(level, None)).await;
            assert_eq!(times, 1, "{what}");
            assert_eq!(once.outcome, came_to.outcome(), "{what}");
            assert_eq!(once.reason.as_deref(), NOT_REPEATED, "{what}");
            assert_eq!(once.attempts[0].reason, came_to.reason, "{what}");
            assert!(!once.attempts[0].is_final, "{what}");

            for order in [get(level), post(level, Some(1))] {
                let (again, times) = after(failure(), order).await;
                assert_eq!((again.outcome, times), (Outcome::Ok, 2), "{what}");
                assert_eq!(again.reason, None, "{what}");
            }

            let (told, times) = after(failure(), post(level, Some(0))).await;
            assert_eq!(times, 1, "{what}");
            assert_eq!(told.reason, came_to.reason, "{what}");
            assert!(told.attempts[0].is_final, "{what}");
        }
    }
}

/// What no request is tried again after says so of a `POST` as of any other,
/// and a policy without retries leaves nothing to say.
#[tokio::test(start_paused = true)]
async fn a_post_that_no_get_would_repeat_ends_as_a_get_does() {
    let wall: Comes = || blocked(Outcome::Forbidden, 1.0);
    let for_good: Comes = || failed("redirect_denied").finally();
    for (level, failure) in [
        (Level::Plain, wall),
        (Level::Plain, for_good),
        (Level::Emulated, for_good),
    ] {
        let (read, _) = after(failure(), get(level)).await;
        let (sent, times) = after(failure(), post(level, None)).await;
        assert_eq!(times, 1, "{level:?}");
        assert_eq!((sent.outcome, sent.reason), (read.outcome, read.reason));
        assert!(sent.attempts[0].is_final, "{level:?}");
    }

    let mut world = World::new(4, "defaults: { retries: 0 }\ndomains: {}\n");
    world.script.then(timed_out());
    let order = post(Level::Emulated, None);
    let report = world.pipeline.fetch(order).await.unwrap();
    assert_eq!(report.reason.as_deref(), Some("timeout"));
    world.shut_down().await;
}

/// Runs `order` as a job's worker does, `earlier` being the attempts before
/// this claim; `None` where the worker is gone after half an hour.
async fn worked(
    world: &World,
    request: RequestId,
    order: FetchOrder,
    earlier: Option<Vec<Attempt>>,
) -> Option<FetchReport> {
    let (_keep, stop) = watch::channel(false);
    let work = world.pipeline.fetch_for_job(request, order, earlier, stop);
    let work = tokio::time::timeout(Duration::from_mins(30), work).await;
    match work.ok()?.unwrap() {
        JobFetch::Finished(report) => Some(*report),
        other => panic!("the fetch did not finish: {other:?}"),
    }
}

/// A server that is killed writes nothing of the attempt it was making. A
/// `POST` counts it all the same when its job is taken up again; a `GET` is
/// asked for again, as before.
#[tokio::test(start_paused = true)]
async fn a_post_whose_worker_was_killed_counts_as_sent() {
    for level in LEVELS {
        for (order, reason, times) in [
            (post(level, None), NOT_REPEATED, 1),
            (post(level, Some(0)), Some("interrupted"), 1),
            (post(level, Some(1)), None, 2),
            (get(level), None, 2),
        ] {
            let what = format!("{level:?} {} {:?}", order.method, order.max_retries);
            let mut world = World::new(4, FAST);
            let request = RequestId::new();
            world.script.takes(Duration::from_hours(1));
            let killed = worked(&world, request, order.clone(), None).await;
            assert!(killed.is_none(), "{what}");
            assert_eq!(asked(&world), 1, "{what}");
            assert_eq!(world.backend.attempts(), [], "{what}");

            world.script.takes(Duration::from_secs(1));
            let ended = worked(&world, request, order.clone(), Some(Vec::new())).await;
            let ended = ended.unwrap();
            assert_eq!(asked(&world), times, "{what}");
            assert_eq!(ended.reason.as_deref(), reason, "{what}");
            let outcome = if times == 1 {
                Outcome::ProviderError
            } else {
                Outcome::Ok
            };
            assert_eq!(ended.outcome, outcome, "{what}");
            // The number of the attempt says that there was one before it.
            let numbers: Vec<u32> = ended.attempts.iter().map(|attempt| attempt.n).collect();
            let expected: &[u32] = match (times, &order.method) {
                (1, _) => &[],
                (_, &http::Method::POST) => &[2],
                _ => &[1],
            };
            assert_eq!(numbers, expected, "{what}");
            world.shut_down().await;
        }
    }
}

/// The server went away between a `POST`'s attempt and its result. It is not
/// sent again, whatever the attempt came to, and says why where a `GET` would
/// be asked for again.
#[tokio::test(start_paused = true)]
async fn a_post_whose_result_was_lost_is_not_sent_again() {
    let for_good: Comes = || failed("redirect_denied").finally();
    let read: Comes = common::ok;
    let cases: [(Comes, Outcome, Option<&str>); 3] = [
        (read, Outcome::ProviderError, NOT_REPEATED),
        (timed_out, Outcome::Timeout, NOT_REPEATED),
        (for_good, Outcome::ProviderError, Some("redirect_denied")),
    ];
    for (first, outcome, reason) in cases {
        let mut world = World::new(4, DEFAULT_DOMAINS);
        world.script.then(first());
        let order = post(Level::Emulated, None);
        let made = world.pipeline.fetch(order.clone()).await.unwrap();
        let request = RequestId::new();
        let attempt = Attempt {
            request_id: request,
            ..made.attempts[0].clone()
        };
        let sent = attempt.started_at;
        world.backend.mark_sent(request, None, sent).await.unwrap();

        let ended = worked(&world, request, order, Some(vec![attempt])).await;
        let ended = ended.unwrap();
        assert_eq!((ended.outcome, ended.reason.as_deref()), (outcome, reason));
        assert_eq!(asked(&world), 1, "{reason:?}");
        world.shut_down().await;
    }
}

/// Two workers have the same `POST`, as after a lease that ran out under the
/// first: whichever comes to it second sends nothing.
#[tokio::test(start_paused = true)]
async fn of_two_workers_with_the_same_post_one_sends_it() {
    let mut world = World::new(1, FAST);
    world.script.takes(Duration::from_secs(5));
    let request = RequestId::new();
    let (_keep, stop) = watch::channel(false);
    // The only persona reads another page while both begin.
    let busy = FetchOrder {
        level: Level::Emulated,
        ..FetchOrder::get("https://shop.example/a".parse().unwrap(), Priority::Job)
    };
    let work = |earlier| {
        let order = post(Level::Emulated, Some(3));
        world
            .pipeline
            .fetch_for_job(request, order, earlier, stop.clone())
    };
    let (busy, first, second) = tokio::join!(
        world.pipeline.fetch(busy),
        work(None),
        work(Some(Vec::new())),
    );
    assert_eq!(busy.unwrap().outcome, Outcome::Ok);
    assert_eq!(asked(&world), 1);
    let (sent, kept): (Vec<_>, Vec<_>) = [first, second].into_iter().partition(Result::is_ok);
    assert_eq!((sent.len(), kept.len()), (1, 1));
    let kept = kept.into_iter().next().unwrap().unwrap_err();
    assert!(kept.is_record_conflict(), "{kept}");
    world.shut_down().await;
}
