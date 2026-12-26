//! A `POST` is sent once unless its caller says how often (F628), over the
//! router of `kage serve` with its database: a fetch, one that is carried on
//! as a job, and the items of a batch, also when their server is killed.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::HashSet;
use std::sync::Mutex;
use std::time::Duration;

use axum::http::StatusCode;
use common::Api;
use common::sched::lab::{FAST, article};
use kage_core::config::Config;
use kage_core::domain::Scope;
use kage_core::duration::HumanDuration;
use serde_json::{Value, json};
use wiremock::matchers::{method, path_regex};
use wiremock::{Mock, Request, ResponseTemplate};

/// Takes the `POST`s of the site: the first at each address gets `first`, any
/// other the page.
async fn takes_orders(api: &Api, first: ResponseTemplate) {
    let known = Mutex::new(HashSet::new());
    let page =
        ResponseTemplate::new(200).set_body_raw(article("Taken"), "text/html; charset=utf-8");
    Mock::given(method("POST"))
        .and(path_regex("^/order/"))
        .respond_with(move |request: &Request| {
            let new = known.lock().unwrap().insert(request.url.path().to_owned());
            if new { first.clone() } else { page.clone() }
        })
        .mount(&api.lab.site)
        .await;
}

/// How often the site was sent the `POST` at `at`.
async fn sent(api: &Api, at: &str) -> usize {
    api.lab.received(at).await.len()
}

/// The `POST` at `at`, for a fetch or an item, with the members of `over`.
fn order(at: &str, over: &Value) -> Value {
    let mut order = json!({
        "url": Api::url(at),
        "method": "POST",
        "body": "a=1",
        "headers": {
            "Content-Type": "application/x-www-form-urlencoded",
            "Referer": Api::url("/form"),
        },
    });
    for (name, value) in over.as_object().unwrap() {
        order[name] = value.clone();
    }
    order
}

fn quick(config: &mut Config) {
    config.jobs.poll_interval = HumanDuration::new(Duration::from_millis(50));
}

async fn result_of(api: &Api, token: &str, request: &Value) -> Value {
    let request = request.as_str().unwrap();
    let result = api.get(token, &format!("/v1/results/{request}")).await;
    assert_eq!(result.status, StatusCode::OK, "{:?}", result.json());
    result.json()
}

#[tokio::test]
async fn a_fetched_post_is_sent_once_unless_its_request_gives_a_number() {
    let mut api = Api::start(3, 149, FAST).await;
    takes_orders(&api, ResponseTemplate::new(503)).await;
    let token = api.key(&[Scope::Fetch]).await;
    for level in [0, 1] {
        for (retries, times) in [(None, 1), (Some(1), 2)] {
            let at = format!("/order/{level}/{times}");
            let mut over = json!({ "level": level });
            if let Some(retries) = retries {
                over["max_retries"] = json!(retries);
            }
            let reply = api.post(&token, "/v1/fetch", &order(&at, &over)).await;
            assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.json());
            let result = reply.json();
            assert_eq!(sent(&api, &at).await, times, "{result}");
            assert_eq!(result["attempts"].as_array().unwrap().len(), times);
            if times == 1 {
                assert_eq!(result["outcome"], "provider_error", "{result}");
                assert_eq!(result["reason"], "post_not_repeated", "{result}");
                assert_eq!(result["status"], 503, "{result}");
                assert_eq!(result["attempts"][0]["reason"], Value::Null, "{result}");
            } else {
                assert_eq!(result["outcome"], "ok", "{result}");
            }
        }
    }
    api.shut_down().await;
}

/// The first answer comes once the fetch is a job's. Its request says there as
/// here how often it may be sent.
#[tokio::test]
async fn a_carried_post_is_sent_once_unless_its_request_gives_a_number() {
    let mut api = Api::start_with(3, 149, FAST, |config| {
        quick(config);
        config.scheduler.sync_wall_time = HumanDuration::new(Duration::from_millis(300));
    })
    .await;
    let late = ResponseTemplate::new(503).set_delay(Duration::from_secs(3));
    takes_orders(&api, late).await;
    let token = api.key(&[Scope::Fetch, Scope::Jobs]).await;
    let work = api.work();
    for (over, times, outcome, reason) in [
        (
            json!({ "level": 1 }),
            1,
            "provider_error",
            json!("post_not_repeated"),
        ),
        (
            json!({ "level": 1, "max_retries": 1 }),
            2,
            "ok",
            Value::Null,
        ),
    ] {
        let at = format!("/order/{times}");
        let reply = api.post(&token, "/v1/fetch", &order(&at, &over)).await;
        assert_eq!(reply.status, StatusCode::ACCEPTED, "{:?}", reply.json());
        let job = reply.json()["job_id"].as_str().unwrap().to_owned();
        let over = |job: &Value| matches!(job["state"].as_str(), Some("succeeded" | "failed"));
        api.job_until(&token, &job, over).await;
        let result = result_of(&api, &token, &reply.json()["id"]).await;
        assert_eq!(result["outcome"], outcome, "{result}");
        assert_eq!(result["reason"], reason, "{result}");
        assert_eq!(sent(&api, &at).await, times, "{result}");
    }
    work.stop().await;
    api.shut_down().await;
}

/// A server is killed while it waits for the answer to an item's `POST`. The
/// next one does not send it again, unless the item or the batch's `defaults`
/// give a number.
#[tokio::test]
async fn a_batchs_post_whose_server_was_killed_is_sent_once() {
    let mut api = Api::start_with(3, 149, FAST, quick).await;
    let never = ResponseTemplate::new(200).set_delay(Duration::from_mins(10));
    takes_orders(&api, never).await;
    let token = api.key(&[Scope::Jobs, Scope::Fetch]).await;
    for (at, defaults, times) in [
        ("/order/none", json!({ "level": 1 }), 1),
        (
            "/order/defaults",
            json!({ "level": 1, "max_retries": 1 }),
            2,
        ),
    ] {
        let batch = json!({
            "type": "batch",
            "items": [order(at, &json!({}))],
            "defaults": defaults,
        });
        let reply = api.post(&token, "/v1/jobs", &batch).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
        let job = reply.json()["id"].as_str().unwrap().to_owned();

        let killed = api.work();
        for _ in 0..1500 {
            if sent(&api, at).await > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(sent(&api, at).await, 1, "{at}");
        killed.kill().await;
        sqlx::query(
            "UPDATE jobs SET lease_until = now() - interval '1 hour' WHERE worker IS NOT NULL",
        )
        .execute(api.lab.store().pool())
        .await
        .unwrap();

        let work = api.work();
        let over = |job: &Value| matches!(job["state"].as_str(), Some("succeeded" | "failed"));
        let done = api.job_until(&token, &job, over).await;
        let items = api.job_items(&token, &job).await;
        let result = result_of(&api, &token, &items[0]["request_id"]).await;
        if times == 1 {
            assert_eq!(done["state"], "failed", "{done}");
            assert_eq!(result["outcome"], "provider_error", "{result}");
            assert_eq!(result["reason"], "post_not_repeated", "{result}");
        } else {
            assert_eq!(done["state"], "succeeded", "{done}");
            assert_eq!(result["outcome"], "ok", "{result}");
        }
        assert_eq!(sent(&api, at).await, times, "{at}: {result}");
        work.stop().await;
    }
    api.shut_down().await;
}
