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
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let jobs = async |body: &Value| api.post(&token, "/v1/jobs", body).await;
    let human = json!({ "level": 3 });
    let five = json!({ "level": 3, "pacing": custom(5) });

    // A batch: 300 pages are a day of one visitor under `human`.
    silent(&jobs(&batch(299, &human)).await, StatusCode::CREATED);
    silent(&jobs(&batch(300, &human)).await, StatusCode::CREATED);
    let reply = jobs(&batch(301, &human)).await;
    let over = json!({
        "site": site(), "pages": 301, "pages_today": 0, "visitors": 1,
        "pages_per_visitor_per_day": 300, "days": 2, "changed_by": ["visitors", "pacing"],
    });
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

    // A flow: its `goto` steps, read by one persona. A hundred steps are
    // never a day under `human`.
    silent(&jobs(&flow(100, None)).await, StatusCode::CREATED);
    silent(&jobs(&flow(4, Some(&custom(5)))).await, StatusCode::CREATED);
    silent(&jobs(&flow(5, Some(&custom(5)))).await, StatusCode::CREATED);
    let steps = told(&jobs(&flow(6, Some(&custom(5)))).await, StatusCode::CREATED);
    assert_eq!(
        (&steps["pages"], &steps["visitors"]),
        (&json!(6), &json!(1))
    );
    assert_eq!(steps["changed_by"], json!(["pacing"]));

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

#[tokio::test]
async fn a_job_keeps_what_its_caller_was_told_and_runs_all_the_same() {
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

    // Its three pages are pages of the key's day there: two more make five,
    // a page more than two visitors read.
    let mut next = batch(2, &json!({ "level": 1, "pacing": custom(2) }));
    next["visitors"] = json!(2);
    let next = told(
        &api.post(&token, "/v1/jobs", &next).await,
        StatusCode::CREATED,
    );
    assert_eq!(
        (&next["pages"], &next["pages_today"], &next["days"]),
        (&json!(2), &json!(3), &json!(2))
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
    assert_eq!(
        told(&third, StatusCode::OK),
        json!({
            "site": site(), "pages": 1, "pages_today": 2, "visitors": 2,
            "pages_per_visitor_per_day": 1, "days": 2, "changed_by": ["pacing"],
        })
    );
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

    let last = last.unwrap();
    assert_eq!(told(&last, StatusCode::ACCEPTED)["pages_today"], 2);
    api.shut_down().await;
}
