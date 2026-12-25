//! What is written down of a persona that a browser led to a page of
//! another site (spec §14, D64): the page is counted there once, and a
//! persona that was the site's scout is so no more, also in a flow and
//! where the server went away between the attempt and that (F317). The
//! browser is scripted and the clock paused.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{World, blocked, id, page_with, server_error};
use kage_browser::contract::{FlowAction, PageResult};
use kage_core::domain::{Attempt, Level, Render};
use kage_core::ids::{JobId, RequestId};
use kage_core::outcome::{BlockType, Outcome};
use kage_core::schedule::politeness::Courtesy;
use kage_core::schedule::queue::Priority;
use kage_scheduler::{
    AttemptOutput, Backend, FetchOrder, FlowPlan, FlowRun, FlowStep, JobFetch, ScoutSettings,
};
use kage_store::repo::Lease;
use serde_json::{Value, json};
use tokio::sync::{Notify, watch};
use url::Url;

const START: &str = "https://free.example/start";
const HOME: &str = "https://free.example/home";
const ELSEWHERE: &str = "https://other.example/page";
const OTHER: &str = "other.example";
/// What the sidecar says of a tab at a very long address there (F414).
const OVERLONG: &str = "an address of more than 8192 characters at https://other.example";
/// Every site read at any hour, one page after the other.
const SITES: &str = "defaults: { pacing: fast, active_hours: ignore }\ndomains: {}\n";

/// A world of `personas` whose first persona is the scout of [`OTHER`].
async fn world(personas: u8) -> World {
    let world = World::new(personas, SITES);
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
    let mut world = World::new(1, SITES);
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

/// F396: another page of that site came after the one the attempt read, or
/// before anybody had counted that one. Each is counted, and once.
#[tokio::test(start_paused = true)]
async fn a_page_is_counted_once_whatever_was_read_after_it() {
    let attempt = stored().await;
    let mut world = world(2).await;
    let later = attempt.finished_at + jiff::SignedDuration::from_secs(5);
    let dispatched = world.backend.dispatched(id(0), OTHER, None, later).await;
    dispatched.unwrap();
    for _ in 0..2 {
        taken_up(&world, Level::Human, vec![attempt.clone()]).await;
        assert_eq!(counted(&world), 2);
    }
    let state = world.backend.domain_state(id(0), OTHER).unwrap();
    assert_eq!(state.last_request_at, Some(later));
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

/// Where one persona both reads a site and scouts it, it stays a site's
/// scout, and what it read is counted once all the same.
#[tokio::test(start_paused = true)]
async fn a_reader_that_is_its_own_scout_is_counted_once_when_it_is_taken_up() {
    let attempt = stored().await;
    let mut world = world(1).await;
    world.pipeline = world.pipeline.clone().with_scouts(ScoutSettings {
        own_scout: true,
        ..ScoutSettings::default()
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
        .led(id(0), SHOP, (attempt.id, attempt.finished_at))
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

/// F492: a sitemap whose request is given up was a scout's to ask for, who
/// read no page of the site it led to: nothing is counted, and it scouts on.
#[tokio::test(start_paused = true)]
async fn a_sitemap_that_is_given_up_costs_no_scout_its_role() {
    let attempt = stored().await;
    let mut world = world(1).await;
    let lease = Lease::new(JobId::new(), uuid::Uuid::now_v7());
    let sitemap = FetchOrder {
        scout: true,
        ..order(Level::Human)
    };
    let request = RequestId::new();
    let ended = world
        .pipeline
        .abandon(request, sitemap, vec![attempt], "interrupted", lease)
        .await
        .unwrap();
    assert_eq!(ended.reason.as_deref(), Some("interrupted"));
    assert_eq!(world.backend.scout_of(OTHER), Some(id(0)));
    assert_eq!(counted(&world), 0);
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
        is_final: false,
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
            failed(
                Render::Http,
                Outcome::ProviderError,
                Some("redirect_denied"),
            ),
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

/// A persona may scout a site again once `egress.scout_quarantine` is over:
/// what it read before that takes no role from it.
#[tokio::test(start_paused = true)]
async fn a_page_read_before_the_quarantine_costs_no_scout_its_role() {
    let read = stored().await;
    let mut world = world(2).await;
    let long_ago = world.now() - jiff::SignedDuration::from_hours(31 * 24);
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
    let run = world.pipeline.fetch(flow_to(gotos)).await.unwrap();
    assert_eq!(run.outcome, Outcome::Ok, "{:?}", run.reason);
}

/// The order of a flow that goes to each of `gotos`.
fn flow_to(gotos: &[&str]) -> FetchOrder {
    let goto = |url: &&str| FlowAction::Goto {
        human: None,
        timeout_ms: None,
        url: (*url).to_owned(),
    };
    FetchOrder {
        flow: Some(FlowPlan {
            actions: gotos.iter().map(goto).collect(),
            typos: false,
        }),
        ..order(Level::Human)
    }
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
        (
            "a tab a click opened",
            home.clone(),
            vec![step(None, &[ELSEWHERE])],
        ),
        (
            "a tab whose address was too long to name",
            home,
            vec![step(None, &[OVERLONG])],
        ),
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
        vec![step(
            None,
            &["about:blank", "an address of more than 8192 characters"],
        )],
    )
    .await;
    assert_eq!(world.backend.scout_of(OTHER), Some(id(0)));
    assert_eq!(counted(&world), 0);
    world.shut_down().await;
}

/// A site a step of the flow names was counted when the flow began.
#[tokio::test(start_paused = true)]
async fn a_site_a_flows_step_names_is_counted_once() {
    let mut world = World::new(1, SITES);
    let page = json!({ "final_url": ELSEWHERE, "documents": [START, ELSEWHERE] });
    flow(&world, &[START, ELSEWHERE], &page, Vec::new()).await;
    assert_eq!(counted(&world), 1);
    world.shut_down().await;
}

/// What the only persona's next visit goes by after a flow that came to
/// `output`: when it leaves, or until when it is refused, and what is known
/// by then of the persona, of the breakers and of the other site's scout.
/// With `away`, the flow's attempt cannot be stored at first and its next
/// try takes until that visit is under way.
async fn next_visit_after(output: AttemptOutput, away: bool) -> impl PartialEq + std::fmt::Debug {
    const PACED: &str = "defaults: { pacing: human, active_hours: ignore }\ndomains: {}\n";
    let mut world = World::new(1, PACED);
    let now = world.now();
    world.backend.set_scout(OTHER, id(0), now).await.unwrap();
    let served = output.outcome().is_success();
    let ended = Arc::new(std::sync::Mutex::new(None));
    let (clock, end) = (Arc::clone(&world.clock), Arc::clone(&ended));
    world.script.then_with(move |_| {
        *end.lock().unwrap() = Some(clock.now());
        output
    });
    let saved = Arc::new(Notify::new());
    if away {
        world.backend.cut_saves(1);
        world.backend.hold_saving(Some(Arc::clone(&saved)));
    }
    let fetch = |order: FetchOrder| {
        let pipeline = world.pipeline.clone();
        tokio::spawn(async move { pipeline.fetch(order).await.unwrap() })
    };
    let ran = fetch(FetchOrder {
        max_retries: Some(0),
        ..flow_to(&[START])
    });
    while ended.lock().unwrap().is_none() {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    let ended = ended.lock().unwrap().unwrap();
    // Longer than any gap, shorter than any cooldown.
    let next = fetch(FetchOrder {
        patience: Some(Duration::from_mins(10)),
        ..order(Level::Human)
    });
    let mut waited = 0;
    while world.script.seen().len() < 2 && !next.is_finished() {
        waited += 1;
        assert!(waited < 100_000, "the persona never came free");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    if away {
        assert!(!ran.is_finished());
        assert_eq!(world.backend.attempts(), [], "still being tried");
    }
    let known = |domain: &str| world.backend.domain_state(id(0), domain);
    let states = (known("free.example"), known(OTHER));
    let breaker = world.backend.facts("free.example").await.unwrap().breaker;
    let scout = world.backend.scout_of(OTHER);
    assert_eq!(states.1.is_some(), served, "where it was led is booked");
    let left = world.script.seen().get(1).map(|seen| seen.at);
    // A page is not asked for in the moment the one before it is over.
    assert_eq!(left.is_some(), served);
    assert!(left.is_none_or(|left| left - ended > jiff::SignedDuration::from_millis(500)));

    world.backend.hold_saving(None);
    let release = async {
        while !(ran.is_finished() && next.is_finished()) {
            saved.notify_waiters();
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    release.await;
    let (ran, next) = (ran.await.unwrap(), next.await.unwrap());
    let flows = world.script.seen();
    let flows = flows.iter().filter(|seen| seen.job.flow.is_some()).count();
    assert_eq!(flows, 1, "the flow ran once");
    let stored = world.backend.attempts();
    let stored = stored.iter().filter(|one| one.request_id == ran.request);
    assert_eq!(stored.count(), 1);
    assert_eq!(known(OTHER), states.1, "counted once");
    world.shut_down().await;
    // Each run has attempts of its own: how many led there is compared.
    let states = [states.0, states.1].map(|state| {
        state.map(|mut state| {
            let led = std::mem::take(&mut state.led_by).len();
            (state, led)
        })
    });
    (left, next.retry_at, states, breaker, scout)
}

/// A flow that was led to [`ELSEWHERE`] by a click and ended on its own site.
fn led_by_a_click() -> AttemptOutput {
    let page = json!({ "final_url": HOME, "documents": [START, ELSEWHERE, HOME] });
    let mut output = page_with(START, &page);
    output.flow = Some(FlowRun {
        steps: vec![step(None, &[])],
        ok: true,
    });
    output
}

/// A flow that met a wall no other persona would pass.
fn walled() -> AttemptOutput {
    let mut output = blocked(Outcome::SoftBlock, 0.9);
    output.classification.retryable = false;
    let wall = output.classification.block.as_mut().unwrap();
    wall.block_type = BlockType::new("login_wall").unwrap();
    output
}

/// F398: while the write of a flow's attempt is tried again, its persona is
/// free, and its next visit goes by all the flow did, as if the attempt had
/// been stored at once: the gap at the site, the day's pages, there and
/// where the flow was led, a wall's cooldown and the site's breaker.
#[tokio::test(start_paused = true)]
async fn a_persona_is_free_and_paced_while_its_flows_attempt_is_tried_again() {
    let stored = next_visit_after(led_by_a_click(), false).await;
    assert_eq!(next_visit_after(led_by_a_click(), true).await, stored);
    let stored = next_visit_after(walled(), false).await;
    assert_eq!(next_visit_after(walled(), true).await, stored);
}

/// F398: a database that is away for a few seconds is away for all that is
/// written of a flow. Nothing of it is lost, and nothing is counted twice
/// because the write after it failed.
#[tokio::test(start_paused = true)]
async fn what_a_flow_did_is_booked_once_when_the_database_is_back() {
    // The site's record of the persona, its breaker, and the other site's.
    let cut = [true, false, true];
    // Also when it goes away just after the attempt was stored (F432).
    for (output, saves) in [
        (walled(), 3),
        (led_by_a_click(), 3),
        (walled(), 0),
        (led_by_a_click(), 0),
        (blocked(Outcome::Forbidden, 1.0), 0),
    ] {
        let served = output.outcome().is_success();
        let mut world = world(1).await;
        world.script.then(output);
        world.backend.cut_saves(saves);
        world.backend.cut_bookings(&cut);
        let run = world
            .pipeline
            .fetch(FetchOrder {
                max_retries: Some(0),
                ..flow_to(&[START])
            })
            .await
            .unwrap();
        assert_eq!(run.outcome.is_success(), served);
        assert_eq!(world.backend.attempts().len(), 1);
        let state = world.backend.domain_state(id(0), "free.example").unwrap();
        assert_eq!(state.requests_today, 1);
        assert_eq!(state.last_outcome, Some(run.outcome));
        assert_eq!(state.block_count_24h, u32::from(!served));
        assert_eq!(state.cooldown_until.is_some(), !served);
        let breaker = world.backend.facts("free.example").await.unwrap().breaker;
        assert_eq!(breaker.is_some(), !served);
        assert_eq!(counted(&world), u32::from(served));
        assert_eq!(world.backend.scout_of(OTHER).is_none(), served);
        world.shut_down().await;
    }
}

/// What a flow's attempt says of its own site's health is known though the
/// page it read of another site could not be booked.
#[tokio::test(start_paused = true)]
async fn a_page_elsewhere_that_cannot_be_booked_hides_no_server_error() {
    let mut world = world(1).await;
    for _ in 0..world.config.scheduler.server_errors.after {
        let mut output = led_by_a_click();
        output.classification = server_error(503).classification;
        output.courtesy = Courtesy::ServerError;
        world.script.then(output);
        // The page elsewhere, for longer than it is tried.
        let mut cut = [true; 40];
        cut[0] = false;
        world.backend.cut_bookings(&cut);
        let order = FetchOrder {
            max_retries: Some(0),
            ..flow_to(&[START])
        };
        let ran = world.pipeline.fetch(order).await.unwrap();
        assert_eq!(ran.outcome, Outcome::ProviderError);
    }
    assert_eq!(counted(&world), 0);
    let pause = world
        .scheduler
        .server_error_pause("free.example", world.now());
    assert!(pause.is_some());
    world.shut_down().await;
}

/// F432: a booking behind a table that is locked for long is tried twice, not
/// four times: the persona waits for it.
#[tokio::test(start_paused = true)]
async fn a_persona_waits_for_two_bookings_behind_a_lock_at_most() {
    const LOCKED: Duration = Duration::from_mins(10);
    let mut world = world(1).await;
    world.script.then(walled());
    world.backend.cut_bookings(&[true; 10]);
    world.backend.slow_bookings(LOCKED);
    let began = tokio::time::Instant::now();
    let order = FetchOrder {
        max_retries: Some(0),
        ..flow_to(&[START])
    };
    world.pipeline.fetch(order).await.unwrap();
    let took = began.elapsed();
    assert!(took >= 2 * LOCKED && took < 3 * LOCKED, "{took:?}");
    assert_eq!(world.backend.attempts().len(), 1);
    world.shut_down().await;
}

/// F435: what a flow came to is kept though what it says of its persona could
/// not be booked, also when its attempt is stored only after that was given up.
/// A flow that is made again ends there: the next one goes by those bookings.
#[tokio::test(start_paused = true)]
async fn a_flow_that_could_not_be_booked_keeps_its_result() {
    let refused = || blocked(Outcome::Forbidden, 1.0);
    // The third fails where it was led only: its own site's record is taken.
    for (output, booked, late, retries, pinned) in [
        (led_by_a_click(), 0, false, 0, false),
        (led_by_a_click(), 0, true, 0, false),
        (led_by_a_click(), 1, false, 0, false),
        (walled(), 0, false, 0, false),
        (refused(), 0, false, 0, false),
        (refused(), 0, false, 1, true),
        (refused(), 0, false, 1, false),
    ] {
        let outcome = output.outcome();
        let mut world = world(1).await;
        world.script.then(output);
        let mut cut = [true; 40];
        cut[..booked].fill(false);
        world.backend.cut_bookings(&cut);
        let saved = Arc::new(Notify::new());
        if late {
            world.backend.cut_saves(1);
            world.backend.hold_saving(Some(Arc::clone(&saved)));
        }
        let answered = async {
            tokio::time::sleep(Duration::from_mins(5)).await;
            assert_eq!(world.backend.attempts().is_empty(), late);
            world.backend.hold_saving(None);
            saved.notify_waiters();
        };
        let order = FetchOrder {
            max_retries: Some(retries),
            pin: pinned.then(|| id(0)),
            ..flow_to(&[START])
        };
        let (ran, ()) = tokio::join!(world.pipeline.fetch(order), answered);
        if retries > 0 && !pinned {
            ran.unwrap_err();
            assert_eq!(world.backend.records(), []);
        } else {
            let ran = ran.unwrap();
            assert_eq!(ran.outcome, outcome);
            assert!(ran.last.is_some(), "what it read is there");
            assert_eq!(world.backend.records()[0].outcome, outcome);
        }
        assert_eq!(world.backend.attempts().len(), 1);
        assert_eq!(counted(&world), 0);
        world.shut_down().await;
    }
}

/// How long a flow's fetch takes that is walled.
async fn walled_in(world: &mut World) -> Duration {
    world.script.then(walled());
    let began = tokio::time::Instant::now();
    let order = FetchOrder {
        max_retries: Some(0),
        ..flow_to(&[START])
    };
    let _ = world.pipeline.fetch(order).await;
    let took = began.elapsed();
    world.shut_down().await;
    took
}

/// A fenced store takes nothing any more, and the server that stops for it
/// has a few seconds: nothing is tried again.
#[tokio::test(start_paused = true)]
async fn nothing_is_tried_again_on_a_fenced_store() {
    let answered = walled_in(&mut world(1).await).await;
    for (saves, bookings) in [(4, 0), (0, 40), (4, 40)] {
        let mut world = world(1).await;
        world.backend.cut_with(|| sqlx::Error::PoolClosed.into());
        world.backend.cut_saves(saves);
        world.backend.cut_bookings(&vec![true; bookings]);
        assert_eq!(walled_in(&mut world).await, answered, "{saves}, {bookings}");
    }
}

/// A flow that its job's cancel cut, or the server's stop: its context is
/// looked after once this is over, and the stop waits.
#[tokio::test(start_paused = true)]
async fn the_bookings_of_a_flow_that_was_cut_are_not_tried_again() {
    for (server_stops, lost) in [(false, 40), (true, 40), (false, 0), (true, 0)] {
        let mut world = world(1).await;
        world.script.takes(Duration::from_mins(5));
        world.backend.cut_bookings(&vec![true; lost]);
        let (_keep, stop) = watch::channel(false);
        let (canceller, cancel) = watch::channel(false);
        let running = {
            let pipeline = world.pipeline.clone();
            tokio::spawn(async move {
                let order = flow_to(&[START]);
                pipeline
                    .fetch_flow_for_job(RequestId::new(), order, None, stop, cancel)
                    .await
            })
        };
        tokio::time::sleep(Duration::from_mins(1)).await;
        let began = tokio::time::Instant::now();
        if server_stops {
            world.pipeline.wind_down(Duration::ZERO).await;
        } else {
            canceller.send(true).unwrap();
        }
        let ran = running.await.unwrap();
        assert_eq!(ran.is_err(), lost > 0, "{server_stops}: {ran:?}");
        assert!(began.elapsed() < Duration::from_secs(1), "{server_stops}");
        // Only after a cancel is the persona kept for the step its context
        // still finishes.
        tokio::time::sleep(Duration::from_secs(1)).await;
        let kept = !server_stops && lost == 0;
        assert_eq!(world.script.settled().len(), usize::from(kept));
        world.shut_down().await;
    }
}

/// A scout that was taken off though the answer was lost is no scout to the
/// next try either, which finds none in the store.
#[tokio::test(start_paused = true)]
async fn a_scout_taken_off_by_a_lost_answer_is_forgotten() {
    let mut world = world(1).await;
    world.script.then(led_by_a_click());
    world.backend.lose_cleared_scout();
    let elsewhere = Url::parse(ELSEWHERE).unwrap();
    let known = world.pipeline.scout_at(&elsewhere).await.unwrap();
    assert_eq!(known, Some(id(0)), "held in memory");
    let run = world.pipeline.fetch(flow_to(&[START])).await.unwrap();
    assert!(run.outcome.is_success());
    assert_eq!(world.backend.scout_of(OTHER), None);
    let known = world.pipeline.scout_at(&elsewhere).await.unwrap();
    assert_eq!(known, None);
    world.shut_down().await;
}
