// try: a carried-over fetch as the server stops, at five forced instants, and one in a session
// crate: kage-api
// limit: 30m
//! Slice 075. Numbers in the `ok` / `not ok` lines are those of the
//! expectations in `agents/075.md`; `0` is a control, or the addendum `A1`
//! there (a session).
//!
//! `Background::worker_only(..).stop()` is the job worker's part of a stop
//! of `kage serve`. The scheduler's part (grant nothing more) is the lab's
//! `shut_down`, which cannot be undone: the one phase that needs it looks at
//! the store only. Every other phase starts a "next server" over the same
//! store and scheduler and follows the `202`'s id there.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout,
    clippy::too_many_lines,
    missing_docs
)]

mod common;

use std::fmt::Display;
use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use common::sched::lab::FAST;
use common::{Api, Background, SITE, ask, hold_back, request};
use kage_core::config::Config;
use kage_core::domain::{Attempt, Scope};
use kage_core::duration::HumanDuration;
use kage_core::ids::RequestId;
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection};
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

/// The checks of one phase: each is said, and the phase fails at its end.
struct Checks {
    phase: &'static str,
    failed: Vec<String>,
}

impl Checks {
    fn new(phase: &'static str) -> Self {
        let _ = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::INFO)
            .with_ansi(false)
            .try_init();
        Self {
            phase,
            failed: Vec::new(),
        }
    }

    fn check(&mut self, number: u32, holds: bool, what: impl Display) {
        let word = if holds { "ok" } else { "not ok" };
        let line = format!("{word} {number} [{}] {what}", self.phase);
        println!("{line}");
        if !holds {
            self.failed.push(line);
        }
    }

    fn note(&self, what: impl Display) {
        println!("# [{}] {what}", self.phase);
    }

    fn end(self) {
        assert!(self.failed.is_empty(), "{:#?}", self.failed);
    }
}

/// A short wall time and a worker that looks often.
fn carries(config: &mut Config) {
    config.jobs.poll_interval = HumanDuration::new(Duration::from_millis(50));
    config.jobs.lease = HumanDuration::new(Duration::from_secs(3));
    config.scheduler.sync_wall_time = HumanDuration::new(Duration::from_millis(300));
}

/// The same, with a stop that waits for no page.
fn carries_and_cuts(config: &mut Config) {
    carries(config);
    config.jobs.wind_down = HumanDuration::new(Duration::ZERO);
}

fn page(title: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_raw(
        format!(
            "<html><head><title>{title}</title></head><body><article><h1>{title}</h1>\
             <p>The shop on the corner has opened at eight for thirty years, and on \
             Saturdays the queue for bread reaches the chemist's door. Nobody minds: \
             the baker knows each of them, and the wait is where the street hears its \
             news.</p><p>This week the news is the new bench by the tram stop, which \
             the council set down facing the wall. Two neighbours turned it round in \
             the evening, and it has stayed that way since.</p></article></body></html>"
        ),
        "text/html; charset=utf-8",
    )
}

async fn serves(api: &Api, at: &str, response: ResponseTemplate) {
    Mock::given(method("GET"))
        .and(path(at))
        .respond_with(response)
        .mount(&api.lab.site)
        .await;
}

/// The first visitor of `at` waits a minute for the page, whoever comes
/// later gets it at once.
async fn slow_once(api: &Api, at: &str) {
    Mock::given(method("GET"))
        .and(path(at))
        .respond_with(page("Late").set_delay(Duration::from_mins(1)))
        .up_to_n_times(1)
        .mount(&api.lab.site)
        .await;
    serves(api, at, page("At once")).await;
}

/// How often the site was asked for a path: the site's own word.
async fn asked(api: &Api, at: &str) -> usize {
    api.lab
        .site
        .received_requests()
        .await
        .unwrap_or_default()
        .iter()
        .filter(|request| request.url.path() == at)
        .count()
}

async fn count(api: &Api, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql)
        .fetch_one(api.lab.store().pool())
        .await
        .unwrap()
}

/// Waits, 30 s at most, until a count has got there.
async fn until_count(api: &Api, sql: &'static str, at_least: i64) {
    for _ in 0..600 {
        if count(api, sql).await >= at_least {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("not met: {sql} never reached {at_least}");
}

async fn until_asked(api: &Api, at: &str) {
    for _ in 0..600 {
        if asked(api, at).await > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("not met: the site was never asked for {at}");
}

async fn claim_of(api: &Api, job: &str) -> Option<uuid::Uuid> {
    sqlx::query_scalar("SELECT worker FROM jobs WHERE id = $1")
        .bind(job.parse::<uuid::Uuid>().unwrap())
        .fetch_one(api.lab.store().pool())
        .await
        .unwrap()
}

async fn attempts_of(api: &Api, request: &str) -> Vec<Attempt> {
    api.lab
        .store()
        .attempts()
        .list_for_request(request.parse::<RequestId>().unwrap())
        .await
        .unwrap()
}

fn told(attempts: &[Attempt]) -> String {
    attempts
        .iter()
        .map(|attempt| {
            format!(
                "{} by {:?}, {} {:?}",
                attempt.n,
                attempt.persona_id.map(|id| id.as_uuid()),
                attempt.outcome.as_str(),
                attempt.reason
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Posts a fetch that outlasts its wall time: the request's id and the job's.
async fn carried(api: &Api, token: &str, body: &Value) -> (String, String) {
    let reply = api.post(token, "/v1/fetch", body).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{:?}", reply.json());
    ids(&reply.json())
}

fn ids(accepted: &Value) -> (String, String) {
    (
        accepted["id"].as_str().unwrap().to_owned(),
        accepted["job_id"].as_str().unwrap().to_owned(),
    )
}

/// Stops the worker as a server's stop does, and says how long that took.
async fn timed_stop(work: Background) -> Duration {
    let begun = Instant::now();
    tokio::time::timeout(Duration::from_mins(2), work.stop())
        .await
        .expect("the stop did not end in two minutes");
    begun.elapsed()
}

fn over(job: &Value) -> bool {
    matches!(
        job["state"].as_str(),
        Some("succeeded" | "partial" | "failed" | "cancelled")
    )
}

/// A server that starts again over the same store: asks it for the job
/// until `done`, two minutes at most, and stops it.
async fn next_server(api: &Api, token: &str, job: &str, done: fn(&Value) -> bool) -> Value {
    let state = api.restarted_state();
    let router = kage_api::router(state.clone());
    let work = Background::worker_only(&state);
    let mut seen = Value::Null;
    for _ in 0..2400 {
        let at = format!("/v1/jobs/{job}");
        seen = ask(&router, request(Method::GET, &at, Some(token), None))
            .await
            .json();
        if done(&seen) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    work.stop().await;
    seen
}

/// What has to hold of the store once everything came to rest.
async fn books(api: &Api, checks: &mut Checks) {
    let none: [(&'static str, &'static str); 6] = [
        (
            "no job is left open",
            "SELECT count(*) FROM jobs WHERE state IN ('queued','running','paused')",
        ),
        (
            "no request is open whose job has ended",
            "SELECT count(*) FROM requests r JOIN jobs j ON j.id = r.job_id \
             WHERE r.finished_at IS NULL AND j.finished_at IS NOT NULL",
        ),
        (
            "no item is open in a job that has ended",
            "SELECT count(*) FROM job_items i JOIN jobs j ON j.id = i.job_id \
             WHERE j.finished_at IS NOT NULL AND i.state IN ('queued','running')",
        ),
        (
            "every job's counters are those of its items",
            "SELECT count(*) FROM (SELECT j.id FROM jobs j LEFT JOIN job_items i \
             ON i.job_id = j.id WHERE j.finished_at IS NOT NULL GROUP BY j.id \
             HAVING j.items_total <> count(i.id) \
             OR j.items_succeeded <> count(i.id) FILTER (WHERE i.state = 'succeeded') \
             OR j.items_failed <> count(i.id) FILTER (WHERE i.state = 'failed') \
             OR j.items_cancelled <> count(i.id) FILTER (WHERE i.state = 'cancelled')) wrong",
        ),
        (
            "every request that ended has a result",
            "SELECT count(*) FROM requests r LEFT JOIN results s ON s.request_id = r.id \
             WHERE r.finished_at IS NOT NULL AND r.api_key_id IS NOT NULL \
             AND s.request_id IS NULL",
        ),
        (
            "no request is left open",
            "SELECT count(*) FROM requests WHERE finished_at IS NULL",
        ),
    ];
    for (what, sql) in none {
        let found = count(api, sql).await;
        checks.check(6, found == 0, format!("books: {what} (found {found})"));
    }
    let robots = asked(api, "/robots.txt").await;
    checks.check(6, robots == 0, "books: /robots.txt was never asked for");
}

/// The result of the `202`'s id: finished, under that id, with `outcome`.
async fn result_is(api: &Api, checks: &mut Checks, token: &str, id: &str, outcome: &str) {
    let reply = api.get(token, &format!("/v1/results/{id}")).await;
    let body = reply.json();
    checks.check(
        4,
        reply.status == StatusCode::OK
            && body["state"] == "finished"
            && body["id"] == id
            && body["outcome"] == outcome,
        format!(
            "GET /v1/results/{{id}}: {} state {} outcome {} reason {}",
            reply.status, body["state"], body["outcome"], body["reason"]
        ),
    );
}

/// The addendum, and 3: a fetch in a session is carried on, the stop cuts
/// its page, and the session's persona cools before the next server takes it
/// up. "A session's fetch waits for the session's persona alone"
/// (runbooks/api.md): nobody else may read it.
#[tokio::test]
async fn a_carried_fetch_of_a_session_is_read_by_no_other_persona_after_a_restart() {
    let mut checks = Checks::new("session, addendum A1");
    let mut api = Api::start_with(2, 149, FAST, |config| {
        carries_and_cuts(config);
        // The control below has to be refused well inside it.
        config.scheduler.sync_wall_time = HumanDuration::new(Duration::from_secs(2));
    })
    .await;
    slow_once(&api, "/held").await;
    serves(&api, "/control", page("Control")).await;
    let token = api.key(&[Scope::Fetch, Scope::Jobs, Scope::Sessions]).await;
    let opened = api
        .post(&token, "/v1/sessions", &json!({ "id": "visit" }))
        .await;
    assert_eq!(opened.status, StatusCode::CREATED, "{:?}", opened.json());
    let in_session =
        |at: &str| json!({ "url": Api::url(at), "level": 1, "session_id": "visit" });

    let work = Background::worker_only(&api.state);
    let (id, job) = carried(&api, &token, &in_session("/held")).await;
    until_asked(&api, "/held").await;
    timed_stop(work).await;

    let cut = attempts_of(&api, &id).await;
    checks.note(format!("after the stop: {}", told(&cut)));
    checks.check(
        3,
        asked(&api, "/held").await == 1
            && cut.len() == 1
            && cut[0].reason.as_deref() == Some("interrupted"),
        "the page was asked for once and is on the record as interrupted",
    );
    let persona = cut[0].persona_id.expect("an attempt has its persona");
    sqlx::query(
        "INSERT INTO persona_domain_state (persona_id, domain, cooldown_until) \
         VALUES ($1, $2, now() + interval '1 hour') \
         ON CONFLICT (persona_id, domain) DO UPDATE SET cooldown_until = EXCLUDED.cooldown_until",
    )
    .bind(persona.as_uuid())
    .bind(SITE)
    .execute(api.lab.store().pool())
    .await
    .unwrap();

    // The control: the session's persona does cool, and a fetch in the
    // session is told so instead of being given to the other persona.
    let control = api.post(&token, "/v1/fetch", &in_session("/control")).await;
    let body = control.json();
    checks.check(
        0,
        body["reason"] == "no_persona" && asked(&api, "/control").await == 0,
        format!(
            "control: a new fetch in the session while its persona cools: {} {} {}",
            control.status, body["outcome"], body["reason"]
        ),
    );

    let seen = next_server(&api, &token, &job, |job| {
        over(job) || job["state"] == "paused"
    })
    .await;
    let after = attempts_of(&api, &id).await;
    checks.note(format!("job on the next server: {seen}"));
    checks.note(format!("attempts: {}", told(&after)));
    let times = asked(&api, "/held").await;
    checks.check(
        0,
        times == 1,
        format!("A1: while its persona cools the carried fetch is asked for by nobody ({times} times in all)"),
    );
    checks.check(
        0,
        after.iter().all(|attempt| attempt.persona_id == Some(persona)),
        "A1: every attempt of the session's request is the session's persona's",
    );
    checks.check(
        0,
        seen["state"] == "paused" && seen["paused"]["reason"] == "no_persona",
        format!(
            "A1: the job waits for the session's persona: state {} paused {}",
            seen["state"], seen["paused"]
        ),
    );
    // A job that waits, as it should, is ended before the books.
    if !over(&seen) {
        api.post(&token, &format!("/v1/jobs/{job}/cancel"), &json!({}))
            .await;
        next_server(&api, &token, &job, over).await;
    }
    books(&api, &mut checks).await;
    api.shut_down().await;
    checks.end();
}

/// 3, 7, 9, 10: the page is cut while a renewal of the carried job's lease
/// is stuck with the database (as F504's test has it for a job).
#[tokio::test]
async fn a_carried_fetch_cut_while_its_renewal_is_held_is_given_back_and_read_once_more() {
    let mut checks = Checks::new("cut, renewal held");
    let mut api = Api::start_with(2, 149, FAST, carries_and_cuts).await;
    slow_once(&api, "/held").await;
    let token = api.key(&[Scope::Fetch, Scope::Jobs]).await;
    let work = Background::worker_only(&api.state);
    let (id, job) = carried(&api, &token, &json!({ "url": Api::url("/held"), "level": 1 })).await;
    until_asked(&api, "/held").await;
    api.hold_renewals().await;

    let took = timed_stop(work).await;

    checks.check(
        7,
        took < Duration::from_secs(10),
        format!("a stop that waits for no page took {took:?}"),
    );
    let times = asked(&api, "/held").await;
    checks.check(9, times == 1, format!("not asked again by the stopping server ({times})"));
    let cut = attempts_of(&api, &id).await;
    checks.check(
        10,
        cut.len() == 1 && cut[0].reason.as_deref() == Some("interrupted"),
        format!("cut and written down: {}", told(&cut)),
    );
    let claim = claim_of(&api, &job).await;
    checks.check(3, claim.is_none(), format!("the job is given back (claim {claim:?})"));
    let queued = count(&api, "SELECT count(*) FROM job_items WHERE state = 'queued'").await;
    let open = count(&api, "SELECT count(*) FROM requests WHERE finished_at IS NULL").await;
    checks.check(3, queued == 1 && open == 1, "the item waits and its request stays open");

    api.fail_held().await;
    sqlx::raw_sql("DROP TRIGGER held ON jobs; DROP FUNCTION held();")
        .execute(api.lab.store().pool())
        .await
        .unwrap();
    let seen = next_server(&api, &token, &job, over).await;
    checks.check(4, seen["state"] == "succeeded", format!("the job ends: {seen}"));
    result_is(&api, &mut checks, &token, &id, "ok").await;
    let times = asked(&api, "/held").await;
    checks.check(3, times == 2, format!("the cut page is asked for twice in all ({times})"));
    books(&api, &mut checks).await;
    api.shut_down().await;
    checks.end();
}

/// 4, 5, 6: the stop comes between the wall time and the `202`, while the
/// job is being written; once with a page that ends inside the wait, once
/// with one that is cut.
async fn stopped_as_it_is_carried_over(cut: bool) {
    let mut checks = Checks::new(if cut {
        "before the 202, cut"
    } else {
        "before the 202, finished"
    });
    let change = if cut { carries_and_cuts } else { carries };
    let mut api = Api::start_with(2, 149, FAST, change).await;
    let (hold, mut answer) = hold_back();
    let hold = std::sync::Mutex::new(Some(hold));
    if cut {
        slow_once(&api, "/held").await;
    } else {
        Mock::given(method("GET"))
            .and(path("/held"))
            .respond_with(move |_: &wiremock::Request| {
                let first = hold.lock().unwrap().take();
                if let Some(hold) = first {
                    hold();
                }
                page("Held")
            })
            .mount(&api.lab.site)
            .await;
    }
    let token = api.key(&[Scope::Fetch, Scope::Jobs]).await;
    // The job's insert waits for the test: the wall time is over, and the
    // caller has no `202` yet.
    sqlx::raw_sql(
        "CREATE FUNCTION gate() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
             PERFORM pg_advisory_xact_lock_shared(75); RETURN NULL; END $$;
         CREATE TRIGGER gate BEFORE INSERT ON jobs EXECUTE FUNCTION gate();",
    )
    .execute(api.lab.store().pool())
    .await
    .unwrap();
    let mut holder = PgConnection::connect(&api.lab.db.url).await.unwrap();
    sqlx::raw_sql("SET statement_timeout = 0; SELECT pg_advisory_lock(75)")
        .execute(&mut holder)
        .await
        .unwrap();
    let work = Background::worker_only(&api.state);

    let body = json!({ "url": Api::url("/held"), "level": 1 });
    let caller = api.post(&token, "/v1/fetch", &body);
    let stop = async {
        // While `hold_back` holds the page, the fixture's site cannot be
        // asked what it saw: its hold says that the page is under way.
        if cut {
            until_asked(&api, "/held").await;
        } else {
            answer.asked().await;
        }
        until_count(
            &api,
            "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND objid = 75 \
             AND NOT granted AND database = \
             (SELECT oid FROM pg_database WHERE datname = current_database())",
            1,
        )
        .await;
        let stopping = tokio::spawn(timed_stop(work));
        if cut {
            until_count(&api, "SELECT count(*) FROM attempts", 1).await;
        } else {
            answer.go();
            until_count(&api, "SELECT count(*) FROM results", 1).await;
        }
        for _ in 0..40 {
            if stopping.is_finished() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let early = stopping.is_finished();
        let jobs = count(&api, "SELECT count(*) FROM jobs").await;
        sqlx::raw_sql("SELECT pg_advisory_unlock(75)")
            .execute(&mut holder)
            .await
            .unwrap();
        (early, jobs, stopping.await.unwrap())
    };
    let (reply, (early, jobs, took)) = tokio::join!(caller, stop);

    // An observation, not a check: a server would close its listener after
    // the answer and exit.
    checks.note(format!(
        "the worker's stop had returned before the job was written: {early} (jobs then: {jobs}); it took {took:?}"
    ));
    let accepted = reply.json();
    checks.check(
        5,
        reply.status == StatusCode::ACCEPTED,
        format!("the caller's answer: {} {accepted}", reply.status),
    );
    if reply.status != StatusCode::ACCEPTED {
        api.shut_down().await;
        checks.end();
        return;
    }
    let (id, job) = ids(&accepted);
    // What the carried fetch writes on its way out.
    for _ in 0..600 {
        if claim_of(&api, &job).await.is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let claim = claim_of(&api, &job).await;
    checks.check(5, claim.is_none(), format!("the job is not left claimed (claim {claim:?})"));

    let seen = next_server(&api, &token, &job, over).await;
    checks.check(4, seen["state"] == "succeeded", format!("the job ends: {seen}"));
    result_is(&api, &mut checks, &token, &id, "ok").await;
    let times = asked(&api, "/held").await;
    let wanted = if cut { 2 } else { 1 };
    checks.check(
        if cut { 3 } else { 2 },
        times == wanted,
        format!("the site was asked {times} times, {wanted} expected"),
    );
    checks.note(format!("attempts: {}", told(&attempts_of(&api, &id).await)));
    let jobs = count(&api, "SELECT count(*) FROM jobs").await;
    checks.check(6, jobs == 1, format!("one job ({jobs})"));
    books(&api, &mut checks).await;
    api.shut_down().await;
    checks.end();
}

#[tokio::test]
async fn a_stop_before_the_202_leaves_a_finished_page_to_be_read_under_its_id() {
    stopped_as_it_is_carried_over(false).await;
}

#[tokio::test]
async fn a_stop_before_the_202_leaves_a_cut_page_to_be_read_under_its_id() {
    stopped_as_it_is_carried_over(true).await;
}

/// 2, 6, 8: the page ends inside the wait and the write of its result is
/// held by a lock.
#[tokio::test]
async fn a_stop_waits_for_the_end_of_a_carried_fetch_to_be_written() {
    let mut checks = Checks::new("end being written");
    let mut api = Api::start_with(2, 149, FAST, carries).await;
    let (hold, mut answer) = hold_back();
    let hold = std::sync::Mutex::new(Some(hold));
    Mock::given(method("GET"))
        .and(path("/held"))
        .respond_with(move |_: &wiremock::Request| {
            let first = hold.lock().unwrap().take();
            if let Some(hold) = first {
                hold();
            }
            page("Held")
        })
        .mount(&api.lab.site)
        .await;
    let token = api.key(&[Scope::Fetch, Scope::Jobs]).await;
    let work = Background::worker_only(&api.state);
    let (id, job) = carried(&api, &token, &json!({ "url": Api::url("/held"), "level": 1 })).await;
    answer.asked().await;
    let mut holder = PgConnection::connect(&api.lab.db.url).await.unwrap();
    sqlx::raw_sql("SET statement_timeout = 0; BEGIN; LOCK TABLE results IN SHARE MODE")
        .execute(&mut holder)
        .await
        .unwrap();

    let stopping = tokio::spawn(timed_stop(work));
    answer.go();
    until_count(
        &api,
        "SELECT count(*) FROM pg_locks WHERE NOT granted AND relation = 'results'::regclass \
         AND database = (SELECT oid FROM pg_database WHERE datname = current_database())",
        1,
    )
    .await;
    // The page has ended, its result cannot be written: the stop must still
    // be waiting two seconds on.
    tokio::time::sleep(Duration::from_secs(2)).await;
    let early = stopping.is_finished();
    sqlx::raw_sql("ROLLBACK").execute(&mut holder).await.unwrap();
    let took = stopping.await.unwrap();

    checks.check(8, !early, format!("the stop waited for the write (it took {took:?})"));
    let results = count(&api, "SELECT count(*) FROM results").await;
    let done = count(&api, "SELECT count(*) FROM jobs WHERE state = 'succeeded'").await;
    checks.check(
        8,
        results == 1 && done == 1,
        format!("when the stop returns, the result ({results}) and the job's end ({done}) are stored"),
    );
    let attempts = attempts_of(&api, &id).await;
    checks.check(2, attempts.len() == 1, format!("one attempt: {}", told(&attempts)));

    let seen = next_server(&api, &token, &job, over).await;
    checks.check(6, seen["state"] == "succeeded", format!("the job: {seen}"));
    result_is(&api, &mut checks, &token, &id, "ok").await;
    let times = asked(&api, "/held").await;
    checks.check(2, times == 1, format!("the site was asked once ({times})"));
    books(&api, &mut checks).await;
    api.shut_down().await;
    checks.end();
}

/// 5, 7: the stop comes while the carried fetch waits in the scheduler's
/// queue for a persona that is two minutes away. The next server cannot be
/// run here (the lab's scheduler is stopped for good): the store is looked
/// at, which is what that server would find.
#[tokio::test]
async fn a_stop_gives_back_a_carried_fetch_that_waits_for_its_persona() {
    let mut checks = Checks::new("waits for a persona");
    let mut api = Api::start_with(2, 149, FAST, carries).await;
    serves(&api, "/later", page("Later")).await;
    let [cools, away] = [api.lab.personas[0].id, api.lab.personas[1].id];
    sqlx::query(
        "INSERT INTO persona_domain_state (persona_id, domain, cooldown_until) \
         VALUES ($1, $2, now() + interval '2 minutes') \
         ON CONFLICT (persona_id, domain) DO UPDATE SET cooldown_until = EXCLUDED.cooldown_until",
    )
    .bind(cools.as_uuid())
    .bind(SITE)
    .execute(api.lab.store().pool())
    .await
    .unwrap();
    sqlx::query(
        "UPDATE personas SET state = 'cooling', cooling_reason = 'selftest_failed' WHERE id = $1",
    )
    .bind(away.as_uuid())
    .execute(api.lab.store().pool())
    .await
    .unwrap();
    let token = api.key(&[Scope::Fetch, Scope::Jobs]).await;
    let work = Background::worker_only(&api.state);
    let (id, job) = carried(&api, &token, &json!({ "url": Api::url("/later"), "level": 1 })).await;
    // It stays in the queue: a second on it is neither paused nor tried.
    tokio::time::sleep(Duration::from_secs(1)).await;
    let before = api.get(&token, &format!("/v1/jobs/{job}")).await.json();
    let claim = claim_of(&api, &job).await;
    checks.check(
        0,
        before["state"] == "running" && claim.is_some() && attempts_of(&api, &id).await.is_empty(),
        format!("caught waiting in the queue: {before}"),
    );

    // As `kage serve` does: the scheduler first, then the worker.
    let begun = Instant::now();
    api.lab.shut_down().await;
    timed_stop(work).await;
    let took = begun.elapsed();

    checks.check(
        7,
        took < Duration::from_secs(10),
        format!("no page under way: the stop took {took:?}"),
    );
    let times = asked(&api, "/later").await;
    let attempts = attempts_of(&api, &id).await;
    checks.check(5, times == 0 && attempts.is_empty(), "the site was not asked for it");
    let claim = claim_of(&api, &job).await;
    checks.check(5, claim.is_none(), format!("the job is given back (claim {claim:?})"));
    let queued = count(&api, "SELECT count(*) FROM job_items WHERE state = 'queued'").await;
    let open = count(&api, "SELECT count(*) FROM requests WHERE finished_at IS NULL").await;
    checks.check(5, queued == 1 && open == 1, "the item waits and its request stays open");
    let waiting = api.get(&token, &format!("/v1/results/{id}")).await;
    checks.check(
        5,
        waiting.status == StatusCode::ACCEPTED && waiting.json()["job_id"] == job.as_str(),
        format!("its result still says it runs: {} {}", waiting.status, waiting.json()),
    );
    api.shut_down().await;
    checks.end();
}
