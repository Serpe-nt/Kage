//! A fetch at level 0 with the caller's credential that is carried on as a
//! job (spec §8.4) and then has to wait: the credential is kept nowhere, so
//! no worker can make the request again.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::time::Duration;

use axum::http::StatusCode;
use common::Api;
use common::sched::lab::{FAST, SITE, article};
use jiff::Timestamp;
use kage_core::domain::Scope;
use kage_core::duration::HumanDuration;
use kage_core::schedule::breaker::BreakerRules;
use kage_scheduler::Backend as _;
use serde_json::{Value, json};
use wiremock::matchers::path;
use wiremock::{Mock, ResponseTemplate};

/// Fetches a page whose first answer is a slow `503`; the site is paused for
/// an hour before that answer comes, and the pause is lifted as soon as the
/// job waits. The job as it ended, the request's result, and how often the
/// site was asked.
async fn carried_into_a_pause(headers: Value) -> (Value, Value, usize) {
    let mut api = Api::start_with(1, 149, FAST, |config| {
        config.jobs.poll_interval = HumanDuration::new(Duration::from_millis(50));
        config.scheduler.sync_wall_time = HumanDuration::new(Duration::from_millis(300));
    })
    .await;
    Mock::given(path("/slow"))
        .respond_with(ResponseTemplate::new(503).set_delay(Duration::from_secs(4)))
        .up_to_n_times(1)
        .mount(&api.lab.site)
        .await;
    let page = ResponseTemplate::new(200).set_body_raw(article("Slow"), "text/html; charset=utf-8");
    Mock::given(path("/slow"))
        .respond_with(page)
        .mount(&api.lab.site)
        .await;
    let token = api.key(&[Scope::Fetch, Scope::Jobs]).await;
    let work = api.work();
    let body = json!({ "url": Api::url("/slow"), "level": 0, "headers": headers });
    let reply = api.post(&token, "/v1/fetch", &body).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{:?}", reply.json());
    let request = reply.json()["id"].as_str().unwrap().to_owned();
    let job = reply.json()["job_id"].as_str().unwrap().to_owned();
    let rules = BreakerRules {
        threshold: 1,
        pause: Duration::from_hours(1),
        max_pause: Duration::from_hours(6),
        trial_timeout: Duration::from_mins(10),
    };
    let paused = api
        .lab
        .backend
        .breaker_block(SITE, &rules, Timestamp::now());
    paused.await.unwrap();

    let over = |job: &Value| matches!(job["state"].as_str(), Some("succeeded" | "failed"));
    let mut done = api
        .job_until(&token, &job, |job| job["state"] == "paused" || over(job))
        .await;
    if done["state"] == "paused" {
        assert_eq!(done["paused"]["reason"], "domain_paused", "{done}");
        for lift in [
            "DELETE FROM domain_breakers",
            "UPDATE job_items SET not_before = now() - interval '1 second'",
            "UPDATE jobs SET paused_until = now() - interval '1 second'",
        ] {
            let pool = api.lab.store().pool();
            sqlx::query(lift).execute(pool).await.unwrap();
        }
        done = api.job_until(&token, &job, over).await;
    }
    let result = api.get(&token, &format!("/v1/results/{request}")).await;
    assert_eq!(result.status, StatusCode::OK, "{:?}", result.json());
    let asked = api.lab.site.received_requests().await.unwrap().len();
    work.stop().await;
    api.shut_down().await;
    (done, result.json(), asked)
}

/// The server never stopped: `interrupted` is not what ended it.
#[tokio::test]
async fn a_carried_fetch_with_a_credential_ends_with_what_it_would_wait_for() {
    let (job, result, asked) = carried_into_a_pause(json!({ "Authorization": "Bearer t" })).await;
    assert_eq!(job["state"], "failed", "{job}");
    assert_eq!(result["outcome"], "provider_error", "{result}");
    assert_eq!(result["reason"], "domain_paused", "{result}");
    // The end of the site's pause of an hour.
    let again: Timestamp = result["retry_at"].as_str().unwrap().parse().unwrap();
    assert!(again > Timestamp::now(), "{result}");
    assert_eq!(asked, 1);
}

/// The same fetch without a credential waits as a job waits, and is read.
#[tokio::test]
async fn a_carried_fetch_without_a_credential_waits_and_is_read() {
    let (job, result, asked) = carried_into_a_pause(json!({ "X-Client": "t" })).await;
    assert_eq!(job["state"], "succeeded", "{job}");
    assert_eq!(result["outcome"], "ok", "{result}");
    assert_eq!(result["retry_at"], Value::Null, "{result}");
    assert_eq!(asked, 2);
}
