//! What is written down of a persona that a browser led to a page of
//! another site (spec §14, D46): the page is counted there once, and a
//! persona that was the site's scout is so no more, also in a flow and
//! where the server went away between the attempt and that (F317). The
//! browser is scripted and the clock paused.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{World, id, page_with};
use kage_browser::contract::{FlowAction, PageResult};
use kage_core::domain::{Attempt, Level, Render};
use kage_core::ids::{JobId, RequestId};
use kage_core::outcome::Outcome;
use kage_core::schedule::queue::Priority;
use kage_scheduler::{
    AttemptOutput, Backend, FetchOrder, FlowPlan, FlowRun, FlowStep, JobFetch, RobotsSettings,
};
use kage_store::repo::Lease;
use serde_json::{Value, json};
use tokio::sync::{Notify, watch};
use url::Url;

const START: &str = "https://free.example/start";
const HOME: &str = "https://free.example/home";
const ELSEWHERE: &str = "https://other.example/page";
const OTHER: &str = "other.example";
const LOOSE: &str = "defaults: { pacing: fast, active_hours: ignore }\n\
                     domains:\n  free.example: { robots: ignore }\n  \
                     other.example: { robots: ignore }\n";

/// A world of `personas` whose first persona is the scout of [`OTHER`].
async fn world(personas: u8) -> World {
    let world = World::new(personas, LOOSE);
    let now = world.now();
    world.backend.set_scout(OTHER, id(0), now).await.unwrap();
    world
}

fn order(level: Level) -> FetchOrder {
    FetchOrder {
        level,
        ..FetchOrder::get(Url::parse(START).unwrap(), Priority::Job)
    }
}

/// How many pages of [`OTHER`] the first persona is counted for today.
fn counted(world: &World) -> u32 {
    let state = world.backend.domain_state(id(0), OTHER);
    state.map_or(0, |state| state.requests_today)
}

/// The page of [`START`] whose redirect led to `to`.
fn led(to: &str) -> AttemptOutput {
    page_with(
        START,
        &json!({
            "final_url": to,
            "redirects": [{ "url": START, "status": 302, "location": to }],
        }),
    )
}

/// The attempt of the first persona that was led to [`ELSEWHERE`], as a
/// server stored it that then went away.
async fn stored() -> Attempt {
    let mut world = World::new(1, LOOSE);
    world.script.then(led(ELSEWHERE));
    let mut read = world.pipeline.fetch(order(Level::Human)).await.unwrap();
    world.shut_down().await;
    assert_eq!(read.attempts.len(), 1);
    let attempt = read.attempts.remove(0);
    assert_eq!(attempt.persona_id, Some(id(0)));
    assert_eq!(attempt.final_url.as_deref(), Some(ELSEWHERE));
    attempt
}

/// Takes the page up again whose attempts were `earlier`, to its end.
async fn taken_up(world: &World, level: Level, earlier: Vec<Attempt>) {
    let request = earlier[0].request_id;
    let (_keep, stop) = watch::channel(false);
    let again = world
        .pipeline
        .fetch_for_job(request, order(level), Some(earlier), stop)
        .await
        .unwrap();
    assert!(matches!(again, JobFetch::Finished(_)), "{again:?}");
}

#[tokio::test(start_paused = true)]
async fn a_scout_that_was_led_to_its_site_gives_the_role_up_after_a_restart() {
    let attempt = stored().await;
    let mut world = world(2).await;
    // However often the page is taken up, what it read is counted once.
    for _ in 0..3 {
        taken_up(&world, Level::Human, vec![attempt.clone()]).await;
        assert_eq!(world.backend.scout_of(OTHER), None);
        assert_eq!(counted(&world), 1);
    }
    let state = world.backend.domain_state(id(0), OTHER).unwrap();
    assert_eq!(state.last_request_at, Some(attempt.finished_at));
    world.shut_down().await;
}

/// F386: a worker whose job another one has taken over still looks at what
/// the attempts before it read. Both look at the same moment; the page is
/// counted once all the same.
#[tokio::test(start_paused = true)]
async fn a_page_two_workers_look_at_together_is_counted_once() {
    let attempt = stored().await;
    let mut world = world(2).await;
    let counting = Arc::new(Notify::new());
    world.backend.hold_counting(Some(Arc::clone(&counting)));
    let both = async {
        // The clock moves once both wait to count.
        tokio::time::sleep(Duration::from_millis(1)).await;
        assert_eq!(counted(&world), 0);
        world.backend.hold_counting(None);
        counting.notify_waiters();
    };
    tokio::join!(
        taken_up(&world, Level::Human, vec![attempt.clone()]),
        taken_up(&world, Level::Human, vec![attempt.clone()]),
        both,
    );
    assert_eq!(counted(&world), 1);
    assert_eq!(world.backend.scout_of(OTHER), None);
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_page_that_was_counted_is_not_counted_again_when_it_is_taken_up() {
    let mut world = world(2).await;
    world.script.then(led(ELSEWHERE));
    let read = world
        .pipeline
        .fetch(FetchOrder {
            pin: Some(id(0)),
            ..order(Level::Human)
        })
        .await
        .unwrap();
    assert_eq!(read.attempts[0].persona_id, Some(id(0)));
    assert_eq!(counted(&world), 1);
    assert_eq!(world.backend.scout_of(OTHER), None);
    taken_up(&world, Level::Human, read.attempts).await;
    assert_eq!(counted(&world), 1);
    world.shut_down().await;
}

/// The page is counted before the role goes, so that a choice of the site's
/// scout made in between finds the persona among the site's readers.
#[tokio::test(start_paused = true)]
async fn a_scout_is_a_reader_of_its_site_before_it_gives_the_role_up() {
    let once = [(OTHER.to_owned(), id(0), true)];
    // When its attempt was made.
    let mut live = world(1).await;
    flow(&live, &[START], &json!({ "final_url": ELSEWHERE }), vec![]).await;
    assert_eq!(live.backend.scouts_taken_off(), once);
    live.shut_down().await;
    // After a restart.
    let attempt = stored().await;
    let mut again = world(2).await;
    taken_up(&again, Level::Human, vec![attempt]).await;
    assert_eq!(again.backend.scouts_taken_off(), once);
    again.shut_down().await;
}

/// Where one persona both reads and asks for the files, it stays a site's
/// scout, and what it read is counted once all the same.
#[tokio::test(start_paused = true)]
async fn a_reader_that_is_its_own_scout_is_counted_once_when_it_is_taken_up() {
    let attempt = stored().await;
    let mut world = world(1).await;
    world.pipeline = world.pipeline.clone().with_robots(RobotsSettings {
        own_scout: true,
        ..RobotsSettings::default()
    });
    for _ in 0..3 {
        taken_up(&world, Level::Human, vec![attempt.clone()]).await;
        assert_eq!(world.backend.scout_of(OTHER), Some(id(0)));
        assert_eq!(counted(&world), 1);
    }
    world.shut_down().await;
}

/// The server went away between two hosts of one site: the one that was
/// not counted yet is.
#[tokio::test(start_paused = true)]
async fn each_host_of_a_site_is_counted_once_after_a_restart() {
    const SHOP: &str = "shop.other.example";
    let read = stored().await;
    let attempt = Attempt {
        redirects: vec![START.to_owned(), format!("https://{SHOP}/")],
        ..read
    };
    let mut world = world(2).await;
    world
        .backend
        .dispatched(id(0), SHOP, None, attempt.finished_at)
        .await
        .unwrap();
    for _ in 0..2 {
        taken_up(&world, Level::Human, vec![attempt.clone()]).await;
        let shop = world.backend.domain_state(id(0), SHOP).unwrap();
        assert_eq!((shop.requests_today, counted(&world)), (1, 1));
        assert_eq!(world.backend.scout_of(OTHER), None);
    }
    world.shut_down().await;
}

/// A page that is not asked for again, its job having been cancelled, was
/// read all the same.
#[tokio::test(start_paused = true)]
async fn a_page_that_is_given_up_after_a_restart_was_read_all_the_same() {
    let attempt = stored().await;
    let mut world = world(1).await;
    let lease = Lease::new(JobId::new(), uuid::Uuid::now_v7());
    let ended = world
        .pipeline
        .abandon(
            RequestId::new(),
            order(Level::Human),
            vec![attempt],
            "cancelled",
            lease,
        )
        .await
        .unwrap();
    assert_eq!(ended.reason.as_deref(), Some("cancelled"));
    assert_eq!(world.backend.scout_of(OTHER), None);
    assert_eq!(counted(&world), 1);
    world.shut_down().await;
}

/// An address that was not asked for, or did not answer, was not read: the
/// scout keeps its role.
#[tokio::test(start_paused = true)]
async fn an_address_an_attempt_did_not_read_costs_no_scout_its_role() {
    let read = stored().await;
    let failed = |render, outcome, reason: Option<&str>| Attempt {
        render,
        outcome,
        reason: reason.map(str::to_owned),
        status: None,
        ..read.clone()
    };
    for (level, attempt) in [
        // Kage's own client stops before a redirect.
        (
            Level::Emulated,
            failed(Render::Http, Outcome::ProviderError, Some("redirect_scout")),
        ),
        (
            Level::Emulated,
            failed(Render::Http, Outcome::RobotsDenied, None),
        ),
        // A browser had no answer.
        (
            Level::Human,
            failed(Render::Browser, Outcome::Timeout, Some("timeout")),
        ),
        // Nothing was kept of the way to an address the guard refused.
        (
            Level::Human,
            Attempt {
                redirects: vec![START.to_owned(), ELSEWHERE.to_owned()],
                final_url: Some("http://127.0.0.1/".to_owned()),
                ..failed(Render::Browser, Outcome::SsrfDenied, Some("ssrf_denied"))
            },
        ),
    ] {
        let mut world = world(2).await;
        let what = format!("{:?} {:?}", attempt.render, attempt.outcome);
        taken_up(&world, level, vec![attempt]).await;
        assert_eq!(world.backend.scout_of(OTHER), Some(id(0)), "{what}");
        assert_eq!(counted(&world), 0, "{what}");
        world.shut_down().await;
    }
}

/// A persona may scout a site again once `robots.scout_quarantine` is over:
/// what it read before that takes no role from it.
#[tokio::test(start_paused = true)]
async fn a_page_read_before_the_quarantine_costs_no_scout_its_role() {
    let read = stored().await;
    let mut world = world(2).await;
    let long_ago = world.now() - chrono::Duration::days(31);
    let attempt = Attempt {
        started_at: long_ago,
        finished_at: long_ago,
        ..read
    };
    taken_up(&world, Level::Human, vec![attempt]).await;
    assert_eq!(world.backend.scout_of(OTHER), Some(id(0)));
    assert_eq!(counted(&world), 0);
    world.shut_down().await;
}

/// A flow that goes to each of `gotos`, whose steps came to `steps` and
/// whose page was `page`; what it read is written down in the world.
async fn flow(world: &World, gotos: &[&str], page: &Value, steps: Vec<FlowStep>) {
    let mut output = page_with(START, page);
    output.flow = Some(FlowRun { steps, ok: true });
    world.script.then(output);
    let goto = |url: &&str| FlowAction::Goto {
        human: None,
        timeout_ms: None,
        url: (*url).to_owned(),
    };
    let run = world
        .pipeline
        .fetch(FetchOrder {
            flow: Some(FlowPlan {
                actions: gotos.iter().map(goto).collect(),
                typos: false,
            }),
            ..order(Level::Human)
        })
        .await
        .unwrap();
    assert_eq!(run.outcome, Outcome::Ok, "{:?}", run.reason);
}

fn step(capture: Option<PageResult>, opened_tabs: &[&str]) -> FlowStep {
    FlowStep {
        index: 1,
        action: "click".to_owned(),
        ok: true,
        duration_ms: 10,
        paced_ms: None,
        error: None,
        capture: capture.map(Box::new),
        opened_tabs: opened_tabs.iter().map(|url| (*url).to_owned()).collect(),
    }
}

#[tokio::test(start_paused = true)]
async fn a_scout_that_a_flow_led_to_its_site_gives_the_role_up() {
    let redirected = json!({
        "final_url": ELSEWHERE,
        "redirects": [{ "url": START, "status": 302, "location": ELSEWHERE }],
    });
    let home = json!({ "final_url": HOME });
    let captured = page_with(ELSEWHERE, &json!({})).page.unwrap();
    for (how, page, steps) in [
        ("a redirect", redirected, vec![]),
        (
            "a click before the last page",
            json!({ "final_url": HOME, "documents": [START, ELSEWHERE, HOME] }),
            vec![step(None, &[])],
        ),
        (
            "a page a step captured",
            home.clone(),
            vec![step(Some(*captured), &[])],
        ),
        ("a tab a click opened", home, vec![step(None, &[ELSEWHERE])]),
    ] {
        let mut world = world(1).await;
        flow(&world, &[START], &page, steps).await;
        assert_eq!(world.backend.scout_of(OTHER), None, "{how}");
        assert_eq!(counted(&world), 1, "{how}");
        world.shut_down().await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_flow_that_read_nothing_of_the_site_leaves_its_scout() {
    let mut world = world(1).await;
    let silent = json!({
        "final_url": HOME,
        "documents": [START, ELSEWHERE, HOME],
        "documents_unanswered": [1],
    });
    flow(
        &world,
        &[START],
        &silent,
        vec![step(None, &["about:blank"])],
    )
    .await;
    assert_eq!(world.backend.scout_of(OTHER), Some(id(0)));
    assert_eq!(counted(&world), 0);
    world.shut_down().await;
}

/// A site a step of the flow names was counted when the flow began.
#[tokio::test(start_paused = true)]
async fn a_site_a_flows_step_names_is_counted_once() {
    let mut world = World::new(1, LOOSE);
    let page = json!({ "final_url": ELSEWHERE, "documents": [START, ELSEWHERE] });
    flow(&world, &[START, ELSEWHERE], &page, Vec::new()).await;
    assert_eq!(counted(&world), 1);
    world.shut_down().await;
}
