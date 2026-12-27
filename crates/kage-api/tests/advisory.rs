//! What a caller is told who asks a site for more than its visitors read in
//! a day (spec §16.7): a notice in the answer that accepts the request, and
//! the request is fetched as asked.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

mod common;

use std::time::Duration;

use axum::http::{Method, StatusCode};
use common::sched::lab::{FAST, SITE, article};
use common::{Api, Reply, clear_of_midnight, request};
use kage_core::domain::Scope;
use kage_core::duration::HumanDuration;
use serde_json::{Value, json};
use wiremock::matchers::{method, path_regex};
use wiremock::{Mock, ResponseTemplate};

/// The shipped default: `human`, 300 pages a day, three visitors at most.
const HUMAN: &str = "defaults: { pacing: human, active_hours: ignore }\ndomains: {}\n";

/// A custom pacing with `cap` pages a day and two visitors at most, that
/// waits for nothing a test would notice.
fn custom(cap: u32) -> Value {
    json!({ "custom": {
        "gap_ms": { "dist": "uniform", "min": 1, "max": 2 },
        "burst_pages": { "min": 50, "max": 50 },
        "burst_break_ms": { "dist": "uniform", "min": 0, "max": 0 },
        "daily_cap_per_persona_per_domain": cap,
        "domain_concurrency": 2,
        "domain_rpm": 1000,
    } })
}

async fn pages(api: &Api, delay: Duration) {
    Mock::given(method("GET"))
        .and(path_regex("^/p/\\d+$"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(article("A page"), "text/html; charset=utf-8")
                .set_delay(delay),
        )
        .mount(&api.lab.site)
        .await;
}

fn url(number: u64) -> String {
    Api::url(&format!("/p/{number}"))
}

/// The host of the lab's site: what the advisory names it by.
fn site() -> &'static str {
    SITE.split(':').next().unwrap()
}

fn batch(count: u64, defaults: &Value) -> Value {
    json!({
        "type": "batch",
        "urls": (1..=count).map(url).collect::<Vec<_>>(),
        "defaults": defaults,
    })
}

fn flow(gotos: u64, pacing: Option<&Value>) -> Value {
    let actions: Vec<Value> = (1..=gotos)
        .map(|number| json!({ "action": "goto", "url": url(number) }))
        .collect();
    let mut flow = json!({ "type": "flow", "level": 3, "actions": actions });
    if let Some(pacing) = pacing {
        flow["pacing"] = pacing.clone();
    }
    flow
}

fn crawl(max_pages: u64, defaults: &Value) -> Value {
    json!({
        "type": "crawl",
        "seeds": [url(1), url(2)],
        "max_pages": max_pages,
        "defaults": defaults,
    })
}

/// What a site's entry says when the request alone is past the line:
/// nothing read or waiting before it, and no end that comes first.
fn alone(pages: u64, visitors: u32, a_day: u32, days: u64, changed_by: &[&str]) -> Value {
    json!({
        "site": site(), "pages": pages, "read_today": 0, "waiting": 0,
        "visitors": visitors, "pages_per_visitor_per_day": a_day, "days": days,
        "changed_by": changed_by, "ends_first": null,
    })
}

/// The one advisory of an accepted request, with its one site.
#[track_caller]
fn told(reply: &Reply, status: StatusCode) -> Value {
    let answer = reply.json();
    assert_eq!(reply.status, status, "{answer}");
    let advisories = answer["advisories"].as_array().unwrap();
    assert_eq!(advisories.len(), 1, "{answer}");
    assert_eq!(advisories[0]["code"], "volume_over_a_day");
    assert_eq!(advisories[0]["sites_total"], 1);
    assert_eq!(advisories[0]["sites"].as_array().unwrap().len(), 1);
    let one = advisories[0]["sites"][0].clone();
    assert_eq!(one["site"], site());
    one
}

/// The answer says nothing: the member is not there.
#[track_caller]
fn silent(reply: &Reply, status: StatusCode) {
    let answer = reply.json();
    assert_eq!(reply.status, status, "{answer}");
    assert!(answer.get("advisories").is_none(), "{answer}");
}

#[tokio::test]
async fn a_job_over_a_days_reading_is_accepted_and_says_so() {
    let mut api = Api::start(2, 149, HUMAN).await;
    // Every request of its own key: a key's open jobs count with its next.
    let jobs = async |body: &Value| {
        let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
        api.post(&token, "/v1/jobs", body).await
    };
    let human = json!({ "level": 3 });
    let five = json!({ "level": 3, "pacing": custom(5) });

    // A batch: 300 pages are a day of one visitor under `human`.
    silent(&jobs(&batch(299, &human)).await, StatusCode::CREATED);
    silent(&jobs(&batch(300, &human)).await, StatusCode::CREATED);
    let reply = jobs(&batch(301, &human)).await;
    let over = alone(301, 1, 300, 2, &["visitors", "pacing"]);
    assert_eq!(told(&reply, StatusCode::CREATED), over);
    assert_eq!(reply.json()["state"], "queued");
    assert_eq!(reply.json()["items"]["total"], 301);
    // Two visitors read them in a day.
    let mut two = batch(301, &human);
    two["visitors"] = json!(2);
    silent(&jobs(&two).await, StatusCode::CREATED);
    // Under a custom pacing its own cap counts.
    silent(&jobs(&batch(4, &five)).await, StatusCode::CREATED);
    silent(&jobs(&batch(5, &five)).await, StatusCode::CREATED);
    let custom_over = told(&jobs(&batch(6, &five)).await, StatusCode::CREATED);
    assert_eq!(custom_over["pages_per_visitor_per_day"], 5);
    assert_eq!(custom_over["days"], 2);
    // A plain client is nobody whose day could be over.
    let plain = jobs(&batch(301, &json!({ "level": 0 }))).await;
    silent(&plain, StatusCode::CREATED);

    // A crawl: its page limit, once for a site however many seeds are there.
    silent(&jobs(&crawl(299, &human)).await, StatusCode::CREATED);
    silent(&jobs(&crawl(300, &human)).await, StatusCode::CREATED);
    let limit = told(&jobs(&crawl(301, &human)).await, StatusCode::CREATED);
    assert_eq!(limit, over);
    silent(&jobs(&crawl(5, &five)).await, StatusCode::CREATED);
    let limit = told(&jobs(&crawl(11, &five)).await, StatusCode::CREATED);
    assert_eq!((&limit["pages"], &limit["days"]), (&json!(11), &json!(3)));

    api.shut_down().await;
}

/// The review of #123, point 4: the scheduler counts a flow once against
/// each of its sites' daily caps, however many pages it opens there.
#[tokio::test]
async fn a_flow_counts_once_on_each_of_its_sites() {
    let mut api = Api::start(2, 149, HUMAN).await;
    for pacing in [None, Some(custom(5)), Some(custom(1))] {
        let token = api.key(&[Scope::Jobs]).await;
        let reply = api
            .post(&token, "/v1/jobs", &flow(6, pacing.as_ref()))
            .await;
        silent(&reply, StatusCode::CREATED);
    }
    // A key's open flows wait, each once: a third is past a cap of 2.
    let token = api.key(&[Scope::Jobs]).await;
    let two = || flow(6, Some(&custom(2)));
    for _ in 0..2 {
        silent(
            &api.post(&token, "/v1/jobs", &two()).await,
            StatusCode::CREATED,
        );
    }
    let over = told(
        &api.post(&token, "/v1/jobs", &two()).await,
        StatusCode::CREATED,
    );
    assert_eq!(
        (&over["pages"], &over["waiting"], &over["days"]),
        (&json!(1), &json!(2), &json!(2))
    );
    api.shut_down().await;
}

/// The review of #123, point 2: what a key's open jobs ask of a site counts
/// with its next request there until it is read or ends unread.
#[tokio::test]
async fn the_pages_of_a_keys_open_jobs_count_until_they_end() {
    let mut api = Api::start_with(2, 149, HUMAN, |config| {
        config.jobs.poll_interval = HumanDuration::new(Duration::from_millis(50));
    })
    .await;
    let token = api.key(&[Scope::Jobs]).await;
    let human = json!({ "level": 3 });

    let first = api.post(&token, "/v1/jobs", &batch(300, &human)).await;
    silent(&first, StatusCode::CREATED);
    let second = api.post(&token, "/v1/jobs", &batch(300, &human)).await;
    let over = told(&second, StatusCode::CREATED);
    assert_eq!(
        (&over["pages"], &over["waiting"], &over["days"]),
        (&json!(300), &json!(300), &json!(2))
    );
    // Ten of them are ten days of one visitor.
    let mut last = None;
    for _ in 2..10 {
        last = Some(api.post(&token, "/v1/jobs", &batch(300, &human)).await);
    }
    let tenth = told(&last.unwrap(), StatusCode::CREATED);
    assert_eq!(
        (&tenth["waiting"], &tenth["days"]),
        (&json!(2700), &json!(10))
    );
    // Another key is told nothing of them.
    let other = api.key(&[Scope::Jobs]).await;
    silent(
        &api.post(&other, "/v1/jobs", &batch(300, &human)).await,
        StatusCode::CREATED,
    );

    // Pages that end unread count no more: the key's jobs are cancelled.
    let open: Vec<String> = sqlx::query_scalar(
        "SELECT id::text FROM jobs WHERE state = 'queued' AND api_key_id = (
             SELECT api_key_id FROM jobs WHERE id = $1::uuid)",
    )
    .bind(first.json()["id"].as_str().unwrap())
    .fetch_all(api.lab.store().pool())
    .await
    .unwrap();
    assert_eq!(open.len(), 10);
    for id in &open {
        let path = format!("/v1/jobs/{id}/cancel");
        assert_eq!(
            api.post(&token, &path, &json!({})).await.status,
            StatusCode::OK
        );
    }
    let work = api.work();
    for id in &open {
        api.job_until(&token, id, |job| job["state"] == "cancelled")
            .await;
    }
    work.stop().await;
    silent(
        &api.post(&token, "/v1/jobs", &batch(300, &human)).await,
        StatusCode::CREATED,
    );
    api.shut_down().await;
}

#[tokio::test]
async fn a_job_keeps_what_its_caller_was_told_and_runs_all_the_same() {
    clear_of_midnight().await;
    let mut api = Api::start_with(2, 149, FAST, |config| {
        config.jobs.poll_interval = HumanDuration::new(Duration::from_millis(50));
    })
    .await;
    pages(&api, Duration::ZERO).await;
    let token = api.key(&[Scope::Jobs]).await;
    let body = batch(3, &json!({ "level": 1, "pacing": custom(2) }));
    let keyed = || {
        let mut request = request(Method::POST, "/v1/jobs", Some(&token), Some(&body));
        request
            .headers_mut()
            .insert("idempotency-key", "order-1".parse().unwrap());
        request
    };

    let accepted = api.send(keyed()).await;
    let over = told(&accepted, StatusCode::CREATED);
    assert_eq!(over["days"], 2);

    // The same request again, and the job when it is read, say the same.
    let again = api.send(keyed()).await;
    assert_eq!(told(&again, StatusCode::OK), over);
    let id = accepted.json()["id"].as_str().unwrap().to_owned();
    // It is a notice: the job is worked to its end, the third page by the
    // persona whose day is not over.
    let work = api.work();
    let ended = api
        .job_until(&token, &id, |job| job["state"] == "succeeded")
        .await;
    assert_eq!(ended["items"]["succeeded"], 3);
    assert_eq!(ended["advisories"][0]["sites"][0], over);
    work.stop().await;

    // Its three pages were read today: two more make five, a page more than
    // two visitors read.
    let mut next = batch(2, &json!({ "level": 1, "pacing": custom(2) }));
    next["visitors"] = json!(2);
    let next = told(
        &api.post(&token, "/v1/jobs", &next).await,
        StatusCode::CREATED,
    );
    assert_eq!(
        (
            &next["pages"],
            &next["read_today"],
            &next["waiting"],
            &next["days"]
        ),
        (&json!(2), &json!(3), &json!(0), &json!(2))
    );
    api.shut_down().await;
}

#[tokio::test]
async fn a_fetch_past_a_days_reading_of_its_site_says_so() {
    clear_of_midnight().await;
    // Four readers, a page a day each, and the site's scout, whose address level 0 leaves
    // through and which reads no page itself. A visitor whose day is over
    // keeps its seat until its visit ends: the third page waits for that.
    let mut api = Api::start_with(5, 149, FAST, |config| {
        config.scheduler.visit_idle = HumanDuration::new(Duration::from_millis(500));
    })
    .await;
    pages(&api, Duration::ZERO).await;
    let token = api.key(&[Scope::Fetch]).await;
    let other = api.key(&[Scope::Fetch]).await;
    let fetch = async |token: &str, number: u64, body: Value| {
        let mut body = body;
        body["url"] = json!(url(number));
        api.post(token, "/v1/fetch", &body).await
    };
    // One page a day and persona, two personas at a time: the third page is
    // past the line.
    let one_a_day = json!({ "level": 1, "pacing": custom(1) });

    // A plain client's pages are nobody's day.
    silent(
        &fetch(&token, 9, json!({ "level": 0 })).await,
        StatusCode::OK,
    );
    silent(&fetch(&token, 1, one_a_day.clone()).await, StatusCode::OK);
    silent(&fetch(&token, 2, one_a_day.clone()).await, StatusCode::OK);
    let third = fetch(&token, 3, one_a_day.clone()).await;

    assert_eq!(third.json()["outcome"], "ok", "{}", third.json());
    let mut over = alone(1, 2, 1, 2, &["pacing"]);
    over["read_today"] = json!(2);
    assert_eq!(told(&third, StatusCode::OK), over);
    // The stored result is the page's, not the day's.
    let id = third.json()["id"].as_str().unwrap().to_owned();
    silent(
        &api.get(&token, &format!("/v1/results/{id}")).await,
        StatusCode::OK,
    );
    // Another key is told nothing of this one's pages, and under the
    // policy's own pacing (`fast`) the same day is far from over.
    silent(&fetch(&other, 4, one_a_day).await, StatusCode::OK);
    silent(
        &fetch(&token, 5, json!({ "level": 1 })).await,
        StatusCode::OK,
    );
    api.shut_down().await;
}

#[tokio::test]
async fn a_fetch_that_is_carried_on_says_so_in_its_202() {
    clear_of_midnight().await;
    let mut api = Api::start_with(3, 149, FAST, |config| {
        config.scheduler.sync_wall_time = HumanDuration::new(Duration::from_millis(300));
    })
    .await;
    pages(&api, Duration::from_millis(1500)).await;
    let token = api.key(&[Scope::Fetch]).await;
    let mut last = None;
    for number in 1..=3 {
        let body = json!({ "url": url(number), "level": 1, "pacing": custom(1) });
        last = Some(api.post(&token, "/v1/fetch", &body).await);
    }

    // The two before it were carried on as jobs: they wait, or were read.
    let over = told(&last.unwrap(), StatusCode::ACCEPTED);
    let before = over["read_today"].as_u64().unwrap() + over["waiting"].as_u64().unwrap();
    assert_eq!(before, 2, "{over}");
    api.shut_down().await;
}

/// Once such a fetch is over, its page was read today as any other.
#[tokio::test]
async fn a_fetch_that_was_carried_on_counts_as_read() {
    clear_of_midnight().await;
    let mut api = Api::start_with(2, 149, FAST, |config| {
        config.scheduler.sync_wall_time = HumanDuration::new(Duration::from_millis(300));
    })
    .await;
    pages(&api, Duration::from_millis(900)).await;
    let token = api.key(&[Scope::Fetch, Scope::Jobs]).await;
    let body = json!({ "url": url(1), "level": 1 });
    let carried = api.post(&token, "/v1/fetch", &body).await;
    assert_eq!(carried.status, StatusCode::ACCEPTED, "{}", carried.json());
    let id = carried.json()["job_id"].as_str().unwrap().to_owned();
    let ended = |job: &Value| job["state"] == "succeeded";
    api.job_until(&token, &id, ended).await;

    let next = batch(2, &json!({ "level": 1, "pacing": custom(1) }));
    let over = told(
        &api.post(&token, "/v1/jobs", &next).await,
        StatusCode::CREATED,
    );
    assert_eq!(
        (&over["read_today"], &over["waiting"]),
        (&json!(1), &json!(0))
    );
    api.shut_down().await;
}

/// The review of #123, point 3: a page that no persona attempted is
/// nobody's day.
#[tokio::test]
async fn a_page_refused_before_any_attempt_counts_for_nothing() {
    clear_of_midnight().await;
    let mut api = Api::start(0, 149, FAST).await;
    let token = api.key(&[Scope::Fetch]).await;
    for number in 1..=4 {
        let body = json!({ "url": url(number), "level": 1, "pacing": custom(1) });
        let reply = api.post(&token, "/v1/fetch", &body).await;
        assert_eq!(reply.json()["reason"], "no_persona", "{}", reply.json());
        assert_eq!(reply.json()["attempts"], json!([]));
        silent(&reply, StatusCode::OK);
    }
    api.shut_down().await;
}

/// The review of #123, point 3: in a session what counts is what its
/// persona read for the key, and what waits in the session.
#[tokio::test]
async fn a_session_counts_the_pages_of_its_persona() {
    clear_of_midnight().await;
    let mut api = Api::start(3, 149, FAST).await;
    pages(&api, Duration::ZERO).await;
    let token = api.key(&[Scope::Fetch, Scope::Jobs, Scope::Sessions]).await;
    for id in ["read", "fresh"] {
        let opened = api.post(&token, "/v1/sessions", &json!({ "id": id })).await;
        assert_eq!(opened.status, StatusCode::CREATED, "{}", opened.json());
    }
    // Three pages in one session, under `fast`.
    for number in 1..=3 {
        let body = json!({ "url": url(number), "level": 1, "session_id": "read" });
        let read = api.post(&token, "/v1/fetch", &body).await;
        assert_eq!(read.json()["outcome"], "ok", "{}", read.json());
    }
    let one = |session: &str| {
        let mut body = batch(1, &json!({ "level": 1, "pacing": custom(2) }));
        body["session_id"] = json!(session);
        body
    };

    // The other session's persona read nothing of the site.
    silent(
        &api.post(&token, "/v1/jobs", &one("fresh")).await,
        StatusCode::CREATED,
    );
    // This one's read three, and a page more is past a cap of 2.
    let over = told(
        &api.post(&token, "/v1/jobs", &one("read")).await,
        StatusCode::CREATED,
    );
    assert_eq!(
        (&over["read_today"], &over["waiting"], &over["visitors"]),
        (&json!(3), &json!(0), &json!(1))
    );
    // A batch that waits in the session counts there, and only there.
    let mut five = batch(5, &json!({ "level": 1, "pacing": custom(10) }));
    five["session_id"] = json!("fresh");
    silent(
        &api.post(&token, "/v1/jobs", &five).await,
        StatusCode::CREATED,
    );
    let waits = told(
        &api.post(&token, "/v1/jobs", &one("fresh")).await,
        StatusCode::CREATED,
    );
    assert_eq!(
        (&waits["read_today"], &waits["waiting"]),
        (&json!(0), &json!(6))
    );
    api.shut_down().await;
}

/// The review of #123, point 5: pages of several pacings are over a day
/// only when no order of reading fits them in one.
#[tokio::test]
async fn pages_of_several_pacings_are_over_a_day_only_when_no_order_fits_one() {
    let mut api = Api::start(2, 149, HUMAN).await;
    let items = |many: u64, few: u64| {
        let mut items: Vec<Value> = (1..=many)
            .map(|number| json!({ "url": url(number), "pacing": custom(10) }))
            .collect();
        items.extend(
            (1..=few).map(|number| json!({ "url": url(100 + number), "pacing": custom(2) })),
        );
        json!({ "type": "batch", "items": items, "defaults": { "level": 3 } })
    };
    let jobs = async |body: &Value| {
        let token = api.key(&[Scope::Jobs]).await;
        api.post(&token, "/v1/jobs", body).await
    };

    // The two pages under a cap of 2 first, then the eight: one day.
    silent(&jobs(&items(8, 2)).await, StatusCode::CREATED);
    let over = told(&jobs(&items(9, 2)).await, StatusCode::CREATED);
    assert_eq!(
        (
            &over["pages"],
            &over["days"],
            &over["pages_per_visitor_per_day"]
        ),
        (&json!(11), &json!(2), &json!(10))
    );
    let few = told(&jobs(&items(1, 3)).await, StatusCode::CREATED);
    assert_eq!(
        (&few["days"], &few["pages_per_visitor_per_day"]),
        (&json!(2), &json!(2))
    );
    api.shut_down().await;
}

/// The review of #123, point 1: a job whose session or deadline ends before
/// its pages can be read is told when, and how many are left.
#[tokio::test]
async fn a_job_is_told_when_its_session_or_its_deadline_ends_it_first() {
    let mut api = Api::start(2, 149, HUMAN).await;
    let token = api.key(&[Scope::Jobs, Scope::Sessions]).await;

    // Eight days of one visitor until the deadline of seven: 2400 pages.
    let late = told(
        &api.post(&token, "/v1/jobs", &batch(3000, &json!({ "level": 3 })))
            .await,
        StatusCode::CREATED,
    );
    assert_eq!(late["days"], 10);
    let ends = &late["ends_first"];
    assert_eq!(
        (&ends["by"], &ends["unread"]),
        (&json!("deadline"), &json!(600))
    );

    // A session of six hours has a day of its persona's, or two: never
    // three, which five pages at a cap of 2 need.
    let opened = api
        .post(&token, "/v1/sessions", &json!({ "id": "short" }))
        .await;
    assert_eq!(opened.status, StatusCode::CREATED, "{}", opened.json());
    let mut body = batch(5, &json!({ "level": 3, "pacing": custom(2) }));
    body["session_id"] = json!("short");
    let reply = api.post(&token, "/v1/jobs", &body).await;
    let short = told(&reply, StatusCode::CREATED);
    assert_eq!(short["days"], 3);
    let ends = &short["ends_first"];
    assert_eq!(ends["by"], "session");
    assert!(ends["unread"] == 1 || ends["unread"] == 3, "{short}");
    let detail = reply.json()["advisories"][0]["detail"]
        .as_str()
        .unwrap()
        .to_owned();
    for said in [
        "its own midnight",
        "sessions.idle_ttl",
        "session_not_found",
        "expired",
    ] {
        assert!(detail.contains(said), "{detail}");
    }
    api.shut_down().await;
}
