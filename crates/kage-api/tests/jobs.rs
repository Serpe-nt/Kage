//! Jobs and their webhooks (spec §16.6, §8.4): `POST /v1/jobs` and what
//! follows from it, over the router of `kage serve` and the scheduler's
//! lab, with the job worker and the webhook sender running as `kage serve`
//! runs them.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

mod common;

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::sync::Arc;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use common::sched::lab::{FAST, FLOW_DWELL_MS, OnFlow, SITE, article};
use common::sched::proxy::TestProxy;
use common::{Api, Background, Held, Reply, ask, hold_back, request};
use hmac::{Hmac, KeyInit, Mac};
use jiff::Timestamp;
use kage_api::jobs::webhook::{Answer, Outgoing, SendError, retry_wait};
use kage_api::{DirectTransport, Transport, WebhookSender};
use kage_core::config::Config;
use kage_core::domain::{
    Attempt, Engine, FetchRecord, Job, JobItem, JobItemState, JobKind, JobOrigin, JobState,
    KeyLimits, Level, Render, RequestRecord, Scope, Timing, Visit,
};
use kage_core::duration::HumanDuration;
use kage_core::ids::{
    ApiKeyId, AttemptId, JobId, JobItemId, PersonaId, RequestId, ResultId, WebhookDeliveryId,
};
use kage_core::outcome::Outcome;
use kage_core::schedule::breaker::BreakerRules;
use kage_core::schedule::queue::Priority;
use kage_proxy::{Clock, CredentialCipher, ManualClock};
use kage_scheduler::{Backend, FetchOrder, FlowPlan};
use kage_store::Store;
use kage_store::repo::Lease;
use serde_json::{Value, json};
use sha2::Sha256;
use sqlx::{Connection, PgConnection};
use wiremock::matchers::{method, path, path_regex};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// A persona may leave a page after half a second.
const BROWSER_FAST: &str =
    "defaults: { pacing: fast, active_hours: ignore, min_dwell: 500ms }\ndomains: {}\n";

/// A worker and a sender that look often: a test does not wait seconds for
/// either.
fn quick(config: &mut Config) {
    config.jobs.poll_interval = HumanDuration::new(Duration::from_millis(50));
    config.jobs.lease = HumanDuration::new(Duration::from_secs(3));
    config.webhooks.poll_interval = HumanDuration::new(Duration::from_millis(50));
}

fn page(title: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_raw(article(title), "text/html; charset=utf-8")
}

/// Serves every `<prefix>/<number>` of the site.
async fn pages(api: &Api, prefix: &str, response: ResponseTemplate) {
    Mock::given(method("GET"))
        .and(path_regex(format!("^{prefix}/\\d+$")))
        .respond_with(response)
        .mount(&api.lab.site)
        .await;
}

fn urls(prefix: &str, count: usize) -> Vec<String> {
    (1..=count)
        .map(|number| Api::url(&format!("{prefix}/{number}")))
        .collect()
}

/// The paths under `prefix` the site was asked for, in order.
async fn asked(api: &Api, prefix: &str) -> Vec<String> {
    api.lab
        .site
        .received_requests()
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|request| request.url.path().to_owned())
        .filter(|path| path.starts_with(prefix))
        .collect()
}

async fn count(api: &Api, table: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
        .fetch_one(api.lab.store().pool())
        .await
        .unwrap()
}

fn ended(job: &Value) -> bool {
    matches!(
        job["state"].as_str(),
        Some("succeeded" | "partial" | "failed" | "cancelled")
    )
}

/// The personas that made the attempts of an item's request.
async fn personas_of(api: &Api, item: &Value) -> Vec<String> {
    let request: RequestId = item["request_id"].as_str().unwrap().parse().unwrap();
    api.lab
        .store()
        .attempts()
        .list_for_request(request)
        .await
        .unwrap()
        .into_iter()
        .map(|attempt| attempt.persona_id.unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn a_batch_is_read_in_order_by_one_visitor_and_every_item_has_its_result() {
    let mut api = Api::start_with(3, 149, FAST, quick).await;
    pages(&api, "/p", page("A page")).await;
    pages(&api, "/other", page("Another page")).await;
    let token = api.key(&[Scope::Jobs, Scope::Fetch]).await;
    let other = api.key(&[Scope::Jobs]).await;
    let listed = urls("/p", 6);
    let body = json!({
        "type": "batch",
        "urls": listed,
        "items": [{ "url": Api::url("/p/7"), "include": ["raw", "headers"] }],
        "defaults": { "level": 1 },
    });
    let keyed = |body: &Value, key: &str| {
        let mut request = request(Method::POST, "/v1/jobs", Some(&token), Some(body));
        request
            .headers_mut()
            .insert("idempotency-key", key.parse().unwrap());
        request
    };

    let reply = api.send(keyed(&body, "nightly-1")).await;

    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let job = reply.json();
    let id = job["id"].as_str().unwrap().to_owned();
    assert_eq!(
        reply.header("location"),
        Some(format!("/v1/jobs/{id}").as_str())
    );
    assert_eq!(reply.header("idempotency-replayed"), None);
    assert_eq!(job["type"], "batch");
    assert_eq!(job["state"], "queued");
    assert_eq!(job["origin"], "api");
    assert_eq!(job["visitors"], 1);
    assert_eq!(
        job["items"],
        json!({ "total": 7, "succeeded": 0, "failed": 0, "cancelled": 0, "pending": 7 })
    );
    assert_eq!(job["webhook"], Value::Null);
    assert_eq!(job["items_url"], format!("/v1/jobs/{id}/items"));
    assert!(job["deadline"].is_string());

    // The same request under the same key is the same job, whatever the
    // order its members are written in; nothing is stored twice.
    let again = api.send(keyed(&body, "nightly-1")).await;
    assert_eq!(again.status, StatusCode::OK, "{:?}", again.json());
    assert_eq!(again.header("idempotency-replayed"), Some("true"));
    assert_eq!(again.json()["id"], id);
    let reordered = json!({
        "defaults": { "level": 1 },
        "items": [{ "include": ["raw", "headers"], "url": Api::url("/p/7") }],
        "urls": listed,
        "type": "batch",
    });
    let again = api.send(keyed(&reordered, "nightly-1")).await;
    assert_eq!(again.status, StatusCode::OK);
    assert_eq!(again.json()["id"], id);
    // Another request under that key is a mistake, and says which job the
    // key names.
    let different = json!({
        "type": "batch", "urls": [Api::url("/other/1")], "defaults": { "level": 1 },
    });
    let refused = api.send(keyed(&different, "nightly-1")).await;
    let problem = refused.problem(StatusCode::CONFLICT, "idempotency_key_reused");
    assert_eq!(problem["job_id"], id);
    // A key belongs to the API key that used it.
    let elsewhere = {
        let mut request = request(Method::POST, "/v1/jobs", Some(&other), Some(&different));
        request
            .headers_mut()
            .insert("idempotency-key", "nightly-1".parse().unwrap());
        api.send(request).await
    };
    assert_eq!(elsewhere.status, StatusCode::CREATED);
    let theirs = elsewhere.json()["id"].as_str().unwrap().to_owned();
    assert_ne!(theirs, id);
    // What cannot be a key is refused before anything else.
    api.send(keyed(&body, "two words"))
        .await
        .problem(StatusCode::UNPROCESSABLE_ENTITY, "validation_failed");
    assert_eq!(count(&api, "jobs").await, 2);
    assert_eq!(count(&api, "job_items").await, 8);

    let work = api.work();
    let done = api.job_until(&token, &id, ended).await;

    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(
        done["items"],
        json!({ "total": 7, "succeeded": 7, "failed": 0, "cancelled": 0, "pending": 0 })
    );
    assert!(done["started_at"].is_string() && done["finished_at"].is_string());
    assert_eq!(done["paused"], Value::Null);

    // The items, page by page, in the order they were given.
    let first = api
        .get(&token, &format!("/v1/jobs/{id}/items?limit=4"))
        .await
        .json();
    assert_eq!(first["items"].as_array().unwrap().len(), 4);
    assert_eq!(first["next_cursor"], "3");
    let rest = api
        .get(&token, &format!("/v1/jobs/{id}/items?limit=4&cursor=3"))
        .await
        .json();
    assert_eq!(rest["items"].as_array().unwrap().len(), 3);
    assert_eq!(rest["next_cursor"], Value::Null);
    let items = api.job_items(&token, &id).await;
    assert_eq!(items.len(), 7);
    let mut visitors = Vec::new();
    for (item, number) in items.iter().zip(1_u64..) {
        assert_eq!(item["seq"], number - 1);
        assert_eq!(item["state"], "succeeded", "{item}");
        assert_eq!(item["url"], Api::url(&format!("/p/{number}")));
        assert_eq!(item["outcome"], "ok");
        assert_eq!(item["error"], Value::Null);
        assert_eq!(item["step"], Value::Null);
        assert!(item["started_at"].is_string() && item["finished_at"].is_string());
        // Its result, as `GET /v1/results/{id}` shows it, without the
        // bodies.
        let result = &item["result"];
        assert_eq!(result["state"], "finished", "{item}");
        assert_eq!(result["outcome"], "ok");
        assert_eq!(result["id"], item["request_id"]);
        // The level of the batch's defaults, which the item did not name.
        assert_eq!(result["level"], 1, "{item}");
        assert_eq!(result["raw_body"], Value::Null);
        let by = personas_of(&api, item).await;
        assert_eq!(by.len(), 1, "{item}");
        visitors.extend(by);
    }
    // One household read the site, though three could have.
    visitors.dedup();
    assert_eq!(visitors.len(), 1, "{visitors:?}");
    assert_eq!(
        asked(&api, "/p/").await,
        ["/p/1", "/p/2", "/p/3", "/p/4", "/p/5", "/p/6", "/p/7"]
    );
    // The body of an item is read like any result's.
    let seventh = items[6]["request_id"].as_str().unwrap();
    let result = api.get(&token, &format!("/v1/results/{seventh}")).await;
    assert_eq!(result.status, StatusCode::OK);
    assert!(
        result.json()["raw_body"]
            .as_str()
            .unwrap()
            .contains("<h1>A page</h1>")
    );
    // Without results: the states and outcomes alone.
    let bare = api
        .get(&token, &format!("/v1/jobs/{id}/items?results=false"))
        .await
        .json();
    for item in bare["items"].as_array().unwrap() {
        assert_eq!(item["result"], Value::Null);
        assert_eq!(item["outcome"], "ok");
    }

    // What is no page of items is refused.
    for bad in ["limit=0", "limit=201", "cursor=abc", "page=2"] {
        let reply = api.get(&token, &format!("/v1/jobs/{id}/items?{bad}")).await;
        assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
    }
    // Another key's job is not there, and neither is one that never was.
    for path in [
        format!("/v1/jobs/{id}"),
        format!("/v1/jobs/{id}/items"),
        "/v1/jobs/not-an-id".to_owned(),
        format!("/v1/jobs/{}", uuid::Uuid::now_v7()),
    ] {
        let key = if path.contains(&id) { &other } else { &token };
        api.get(key, &path)
            .await
            .problem(StatusCode::NOT_FOUND, "job_not_found");
    }
    api.post(&other, &format!("/v1/jobs/{id}/cancel"), &json!({}))
        .await
        .problem(StatusCode::NOT_FOUND, "job_not_found");
    // A job that has ended is answered as it ended.
    let late = api
        .call(
            Method::POST,
            &format!("/v1/jobs/{id}/cancel"),
            Some(&token),
            None,
        )
        .await;
    assert_eq!(late.status, StatusCode::OK);
    assert_eq!(late.json()["state"], "succeeded");
    assert_eq!(late.json()["cancel_requested"], false);

    // The other key's job ran too, beside it.
    let theirs = api.job_until(&other, &theirs, ended).await;
    assert_eq!(theirs["state"], "succeeded");
    work.stop().await;
    api.shut_down().await;
}

/// A request that is refused: its body, the code, and what the problem
/// names beside it.
type Case = (Value, &'static str, Option<(&'static str, Value)>);

/// Follow-up F54. A batch of two visitors, and of the pool's two personas
/// one cools on the site for an hour: the other reads every page, one
/// after another, and the batch never waits for the hour. The second page
/// used to be refused with the end of that cooldown while the first was
/// being read, and the job worker then left the site alone until then.
#[tokio::test]
async fn a_batch_waits_for_its_reader_and_not_for_a_persona_that_cools() {
    let mut api = Api::start_with(2, 149, FAST, quick).await;
    // Pages that take a moment: the second is asked for while the first
    // is being read.
    pages(
        &api,
        "/w",
        page("A page").set_delay(Duration::from_millis(700)),
    )
    .await;
    sqlx::query(
        "INSERT INTO persona_domain_state (persona_id, domain, cooldown_until)          VALUES ($1, $2, now() + interval '1 hour')          ON CONFLICT (persona_id, domain) DO UPDATE SET cooldown_until = EXCLUDED.cooldown_until",
    )
    .bind(api.lab.personas[0].id.as_uuid())
    .bind(SITE)
    .execute(api.lab.store().pool())
    .await
    .unwrap();
    let token = api.key(&[Scope::Jobs]).await;
    let batch = json!({
        "type": "batch",
        "urls": urls("/w", 4),
        "visitors": 2,
        "defaults": { "level": 1 },
    });
    let reply = api.post(&token, "/v1/jobs", &batch).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();

    let work = api.work();
    let done = api
        .job_until(&token, &id, |job| ended(job) || job["state"] == "paused")
        .await;

    assert_eq!(done["state"], "succeeded", "{done}");
    let reader = api.lab.personas[1].id.to_string();
    for item in api.job_items(&token, &id).await {
        assert_eq!(personas_of(&api, &item).await, [reader.as_str()]);
    }
    assert_eq!(asked(&api, "/w/").await.len(), 4);
    work.stop().await;
    api.shut_down().await;
}

#[tokio::test]
async fn a_job_is_accepted_whole_or_not_at_all() {
    let rules = "defaults: { pacing: fast, active_hours: ignore }\n\
                 domains:\n  driven.kage.test: { driver_input: true }\n";
    let mut api = Api::start_with(1, 149, rules, quick).await;
    let token = api.key(&[Scope::Jobs]).await;
    let fetch_only = api.key(&[Scope::Fetch]).await;
    let batch = |change: Value| {
        let mut body =
            json!({ "type": "batch", "urls": [Api::url("/a")], "defaults": { "level": 3 } });
        for (name, value) in change.as_object().unwrap() {
            body[name.as_str()] = value.clone();
        }
        body
    };
    let flow = |actions: Value| json!({ "type": "flow", "level": 3, "actions": actions });
    let start = json!([{ "action": "goto", "url": Api::url("/start") }]);
    let hook = json!({ "url": "https://hooks.example.org/kage", "secret": "a secret of sixteen bytes or more" });

    // Who may: the `jobs` scope, and `sessions` for a session.
    api.post(&fetch_only, "/v1/jobs", &batch(json!({})))
        .await
        .problem(StatusCode::FORBIDDEN, "scope_missing");
    api.post(
        &token,
        "/v1/jobs",
        &batch(json!({ "session_id": "proj-1" })),
    )
    .await
    .problem(StatusCode::FORBIDDEN, "scope_missing");
    api.call(Method::POST, "/v1/jobs", None, Some(&batch(json!({}))))
        .await
        .problem(StatusCode::UNAUTHORIZED, "missing_key");

    let cases: Vec<Case> = vec![
        (json!({ "type": "batch" }), "validation_failed", None),
        (
            json!({ "type": "sitemap", "urls": [] }),
            "validation_failed",
            None,
        ),
        (batch(json!({ "surprise": 1 })), "validation_failed", None),
        // Every item passes the checks of a fetch, and says which did not.
        (
            batch(json!({ "urls": [Api::url("/a"), "http://10.0.0.5/admin"] })),
            "ssrf_denied",
            Some(("item", json!(1))),
        ),
        (
            batch(json!({ "urls": [Api::url("/a"), "http://localhost../"] })),
            "ssrf_denied",
            Some(("item", json!(1))),
        ),
        (
            batch(json!({ "items": [{ "url": Api::url("/b"), "render": "paper" }] })),
            "validation_failed",
            Some(("item", json!(1))),
        ),
        // The render mode of 1.x is gone from an item as from a fetch.
        (
            batch(json!({ "items": [{ "url": Api::url("/b"), "render": "http" }] })),
            "validation_failed",
            Some(("item", json!(1))),
        ),
        (
            batch(json!({ "defaults": { "url": Api::url("/c") } })),
            "validation_failed",
            None,
        ),
        // Every item ends with a level: its own, or the batch's default.
        (
            batch(json!({ "defaults": {} })),
            "level_required",
            Some(("item", json!(0))),
        ),
        (
            batch(json!({
                "defaults": {},
                "items": [{ "url": Api::url("/b"), "level": 1 }],
            })),
            "level_required",
            Some(("field", json!("level"))),
        ),
        // A null is no level: not the default's, not one that is left out, and
        // it is refused where it was written, also when nobody uses it (F714).
        (
            batch(json!({ "items": [{ "url": Api::url("/b"), "level": null }] })),
            "validation_failed",
            Some(("field", json!("items[0].level"))),
        ),
        (
            batch(json!({ "defaults": { "level": null } })),
            "validation_failed",
            Some(("field", json!("defaults.level"))),
        ),
        (
            json!({
                "type": "batch", "defaults": { "level": null },
                "items": [{ "url": Api::url("/b"), "level": 1 }],
            }),
            "validation_failed",
            Some(("field", json!("defaults.level"))),
        ),
        (
            json!({ "type": "flow", "level": null, "actions": start }),
            "validation_failed",
            Some(("field", json!("level"))),
        ),
        // An item is checked at its level as a fetch would be.
        (
            batch(json!({
                "items": [{ "url": Api::url("/b"), "level": 1, "include": ["dom"] }],
            })),
            "level_include_conflict",
            Some(("item", json!(1))),
        ),
        // A job keeps its items until they run, and Kage holds no
        // caller's credential: a batch takes none, at any level.
        (
            batch(json!({
                "defaults": { "level": 0 },
                "items": [{ "url": Api::url("/b"), "headers": { "Authorization": "Bearer t0k3n" } }],
            })),
            "header_denied",
            Some(("item", json!(1))),
        ),
        (
            batch(json!({ "defaults": { "level": 0, "headers": { "Cookie": "sid=1" } } })),
            "header_denied",
            Some(("header", json!("Cookie"))),
        ),
        // The defaults' headers too, though every item has its own (F513).
        (
            json!({
                "type": "batch", "defaults": { "level": 0, "headers": { "Cookie": "sid=1" } },
                "items": [{ "url": Api::url("/b"), "headers": { "X-A": "1" } }],
            }),
            "header_denied",
            Some(("header", json!("Cookie"))),
        ),
        (
            batch(json!({ "defaults": { "level": 0, "headers": { " Cookie": "sid=1" } } })),
            "header_invalid",
            Some(("header", json!(" Cookie"))),
        ),
        // Visitors are personas, and a plain client has none.
        (
            batch(json!({ "visitors": 1, "defaults": { "level": 0 } })),
            "validation_failed",
            Some(("field", json!("visitors"))),
        ),
        // More visitors than the site's pacing has places for.
        (batch(json!({ "visitors": 11 })), "validation_failed", None),
        (batch(json!({ "visitors": 0 })), "validation_failed", None),
        // A receiver nobody listed, whatever else is right about it.
        (
            batch(json!({ "webhook": hook })),
            "webhook_origin_not_allowed",
            Some(("field", json!("webhook.url"))),
        ),
        // A flow begins on a page, goes nowhere the guard refuses, and is
        // done by the persona's own hands unless the operator said the
        // site does not look.
        (
            flow(json!([{ "action": "click", "selector": "#next" }])),
            "validation_failed",
            None,
        ),
        (
            flow(json!([
                { "action": "goto", "url": Api::url("/start") },
                { "action": "goto", "url": "http://169.254.169.254/latest/meta-data" },
            ])),
            "ssrf_denied",
            Some(("step", json!(1))),
        ),
        (
            flow(json!([{ "action": "goto", "url": "http://localhost../" }])),
            "ssrf_denied",
            Some(("step", json!(0))),
        ),
        (
            flow(json!([
                { "action": "goto", "url": Api::url("/start") },
                { "action": "click", "selector": "#next", "human": false },
            ])),
            "driver_input_denied",
            Some(("step", json!(1))),
        ),
        // A selector is CSS (F701).
        (
            flow(json!([
                { "action": "goto", "url": Api::url("/start") },
                { "action": "click", "selector": "//button" },
            ])),
            "validation_failed",
            Some(("field", json!("actions[1].selector"))),
        ),
        (flow(json!([])), "validation_failed", None),
        // A flow is a script in a browser: it names level 2 or 3, and the
        // habits of a person are level 3's.
        (
            json!({ "type": "flow", "actions": start }),
            "level_required",
            Some(("field", json!("level"))),
        ),
        (
            json!({ "type": "flow", "level": 1, "actions": start }),
            "validation_failed",
            Some(("field", json!("level"))),
        ),
        (
            json!({ "type": "flow", "level": 0, "actions": start }),
            "validation_failed",
            Some(("field", json!("level"))),
        ),
        (
            json!({ "type": "flow", "level": 2, "actions": start, "behavior": { "dwell_ms": 4000 } }),
            "validation_failed",
            Some(("field", json!("behavior"))),
        ),
    ];
    for (body, code, extension) in cases {
        let reply = api.post(&token, "/v1/jobs", &body).await;
        let problem = reply.problem(StatusCode::UNPROCESSABLE_ENTITY, code);
        if let Some((name, value)) = extension {
            assert_eq!(problem[name], value, "{body}: {problem}");
        }
    }
    // A crawl needs a scope of its own (`tests/crawl.rs` has the rest).
    api.post(
        &token,
        "/v1/jobs",
        &json!({ "type": "crawl", "seeds": [Api::url("/")], "defaults": { "level": 1 } }),
    )
    .await
    .problem(StatusCode::FORBIDDEN, "scope_missing");
    // Nothing of any of them was stored.
    assert_eq!(count(&api, "jobs").await, 0);
    assert_eq!(count(&api, "job_items").await, 0);

    // Where the operator said so, the driver may act.
    let driven = flow(json!([
        { "action": "goto", "url": "http://driven.kage.test/start" },
        { "action": "click", "selector": "#next", "human": false },
    ]));
    let reply = api.post(&token, "/v1/jobs", &driven).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    assert_eq!(reply.json()["type"], "flow");
    assert_eq!(reply.json()["items"]["total"], 3);
    assert_eq!(reply.json()["visitors"], Value::Null);

    // A server that is stopping accepts nothing new.
    api.state.stop();
    api.post(&token, "/v1/jobs", &batch(json!({})))
        .await
        .problem(StatusCode::SERVICE_UNAVAILABLE, "unavailable");
    api.shut_down().await;
}

#[tokio::test]
async fn a_flow_runs_its_steps_in_one_browser_and_each_capture_is_a_result() {
    let mut api = Api::start_with(2, 149, BROWSER_FAST, quick).await;
    let token = api.key(&[Scope::Jobs, Scope::Fetch]).await;
    api.lab.chromium.with(|sidecar| {
        sidecar.pages.insert(
            Api::url("/product/7"),
            json!({ "title": "A lamp", "dom_html": article("A lamp") }),
        );
    });
    let script = json!({
        "type": "flow",
        "level": 3,
        "actions": [
            { "action": "goto", "url": Api::url("/start") },
            { "action": "type", "selector": "input[name=q]", "text": "lamp" },
            { "action": "press", "key": "Enter" },
            { "action": "wait_for", "selector": "#results" },
            { "action": "extract", "include": ["dom"] },
            { "action": "goto", "url": Api::url("/product/7") },
            { "action": "extract", "include": ["dom", "headers"] },
            { "action": "back" },
        ],
        "include": ["dom"],
        "behavior": { "dwell_ms": 4000 },
    });

    let reply = api.post(&token, "/v1/jobs", &script).await;

    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    // One item per step, and one for the page the flow ends on.
    assert_eq!(reply.json()["items"]["total"], 9);
    let work = api.work();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");

    // One flow in one browser: the whole script at once, paced.
    let (flows, navigated) = api
        .lab
        .chromium
        .with(|sidecar| (sidecar.flows.clone(), sidecar.navigated.clone()));
    assert_eq!((flows.len(), navigated.len()), (1, 0));
    assert_eq!(flows[0]["actions"].as_array().unwrap().len(), 8);
    assert_eq!(flows[0]["behavior"]["pace"]["dwell_ms"], 4000);
    assert_eq!(flows[0]["behavior"]["pace"]["min_dwell_ms"], 500);

    let items = api.job_items(&token, &id).await;
    assert_eq!(items.len(), 9);
    let actions: Vec<&str> = items
        .iter()
        .map(|item| item["step"]["action"].as_str().unwrap())
        .collect();
    assert_eq!(
        actions,
        [
            "goto", "type", "press", "wait_for", "extract", "goto", "extract", "back", "final"
        ]
    );
    for (item, index) in items.iter().zip(0_u64..).take(8) {
        assert_eq!(item["state"], "succeeded", "{item}");
        assert_eq!(item["url"], Value::Null);
        let step = &item["step"];
        assert_eq!(step["ok"], true);
        assert_eq!(step["duration_ms"], 12 + index);
        assert_eq!(step["paced_ms"], 7);
        // No step of this flow opened a tab (F184).
        assert_eq!(step["opened_tabs"], json!([]));
        assert_eq!(step["error"], Value::Null);
        // Only a step that captured the page names a result.
        let captured = matches!(index, 4 | 6);
        assert_eq!(item["request_id"].is_string(), captured, "{item}");
        assert_eq!(item["result"].is_object(), captured, "{item}");
    }
    // The step the flow's request was written with keeps when it was begun
    // (F591).
    assert!(items[0]["started_at"].is_string(), "{}", items[0]);
    // What each `extract` captured is a result of its own.
    let listing = &items[4]["result"];
    assert_eq!(listing["final_url"], Api::url("/start"));
    assert_eq!(listing["outcome"], "ok");
    let product = items[6]["request_id"].as_str().unwrap();
    let stored = api.get(&token, &format!("/v1/results/{product}")).await;
    assert_eq!(stored.status, StatusCode::OK, "{:?}", stored.json());
    let stored = stored.json();
    assert_eq!(stored["final_url"], Api::url("/product/7"));
    assert!(
        stored["dom_html"]
            .as_str()
            .unwrap()
            .contains("<h1>A lamp</h1>")
    );
    // The last item is the page the flow ended on: the flow's own request,
    // with its one attempt.
    let last = &items[8];
    // Each has the parts its own `include` names, here and as a result, and
    // no other (F710).
    let read = async |item: &Value| {
        let id = item["request_id"].as_str().unwrap();
        api.get(&token, &format!("/v1/results/{id}")).await.json()
    };
    for (item, headers) in [(&items[4], false), (&items[6], true), (last, false)] {
        assert_eq!(item["result"]["headers"].is_array(), headers, "{item}");
        let stored = read(item).await;
        assert_eq!(stored["headers"].is_array(), headers, "{stored}");
        assert!(stored["dom_html"].is_string(), "{stored}");
    }
    assert_eq!(last["state"], "succeeded");
    assert_eq!(last["outcome"], "ok");
    assert_eq!(last["result"]["final_url"], Api::url("/start"));
    assert_eq!(personas_of(&api, last).await.len(), 1);
    assert_ne!(last["request_id"], items[4]["request_id"]);
    // What the persona dwelt on the two pages it was sent to, not the median
    // the flow asked for (F705).
    let behavior = &last["result"]["behavior"];
    assert_eq!(behavior["dwell_ms"], 2 * FLOW_DWELL_MS, "{behavior}");
    assert_eq!(behavior["moves"], 2, "{behavior}");

    // A step that fails ends the flow there: what ran before it stands,
    // what comes after it did not run, and nobody else tries the script.
    api.lab.chromium.with(|sidecar| {
        sidecar.next_flows.push_back(json!({
            "fail": { "index": 3, "error": "selector_not_found: #results" },
        }));
    });
    let reply = api.post(&token, "/v1/jobs", &script).await;
    let broken = reply.json()["id"].as_str().unwrap().to_owned();
    let done = api.job_until(&token, &broken, ended).await;
    assert_eq!(done["state"], "partial", "{done}");
    assert_eq!(done["items"]["succeeded"], 3);
    assert_eq!(done["items"]["failed"], 6);
    let items = api.job_items(&token, &broken).await;
    assert_eq!(items[3]["state"], "failed");
    assert_eq!(items[3]["error"], "selector_not_found: #results");
    assert_eq!(items[3]["step"]["ok"], false);
    for item in &items[4..8] {
        assert_eq!(item["state"], "failed");
        assert_eq!(item["error"], "not_run");
        assert_eq!(item["step"]["ok"], Value::Null);
    }
    assert_eq!(items[8]["state"], "failed");
    assert_eq!(items[8]["error"], "flow_step_failed");
    assert_eq!(api.lab.chromium.with(|sidecar| sidecar.flows.len()), 2);
    work.stop().await;
    api.shut_down().await;
}

/// How many items of batches at level 1 ended as `state`, as the metric says.
fn counted_as(rendered: &str, state: &str) -> Option<u32> {
    let count = rendered.lines().find_map(|line| {
        let of = |label: &str| line.contains(label);
        let state = format!("state=\"{state}\"");
        (line.starts_with("kage_job_items_total{")
            && of("job_type=\"batch\"")
            && of("level=\"1\"")
            && of(&state))
        .then(|| line.rsplit(' ').next())
        .flatten()
    });
    count.map(|count| count.parse().unwrap())
}

#[tokio::test]
async fn a_cancel_stops_a_job_within_one_item() {
    // The test's runtime has one thread, so this recorder sees all of it.
    let (recorder, counted) = kage_api::metrics::local().unwrap();
    let _recording = metrics::set_default_local_recorder(&recorder);
    let mut api = Api::start_with(2, 149, FAST, quick).await;
    pages(
        &api,
        "/slow",
        page("Slow").set_delay(Duration::from_millis(500)),
    )
    .await;
    let token = api.key(&[Scope::Jobs]).await;
    let batch = json!({ "type": "batch", "urls": urls("/slow", 12), "defaults": { "level": 1 } });

    // Before anybody worked it: nothing of it is ever fetched.
    let reply = api.post(&token, "/v1/jobs", &batch).await;
    let early = reply.json()["id"].as_str().unwrap().to_owned();
    let cancelled = api
        .call(
            Method::POST,
            &format!("/v1/jobs/{early}/cancel"),
            Some(&token),
            None,
        )
        .await;
    assert_eq!(cancelled.status, StatusCode::OK);
    assert_eq!(cancelled.json()["cancel_requested"], true);
    assert_eq!(cancelled.json()["state"], "queued");
    let work = api.work();
    let done = api.job_until(&token, &early, ended).await;
    assert_eq!(done["state"], "cancelled");
    assert_eq!(done["items"]["cancelled"], 12);
    // Items that ended as they waited are counted like any other (F591).
    assert_eq!(counted_as(&counted.render(), "cancelled"), Some(12));
    assert_eq!(asked(&api, "/slow/").await.len(), 0);

    // While it is read: the page that is being fetched is finished, and
    // not one more is begun.
    let reply = api.post(&token, "/v1/jobs", &batch).await;
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    api.job_until(&token, &id, |job| {
        job["items"]["succeeded"].as_u64() >= Some(2)
    })
    .await;
    let at_cancel = api
        .call(
            Method::POST,
            &format!("/v1/jobs/{id}/cancel"),
            Some(&token),
            None,
        )
        .await
        .json();
    assert_eq!(at_cancel["cancel_requested"], true);
    let before = at_cancel["items"]["succeeded"].as_u64().unwrap();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "cancelled", "{done}");
    let succeeded = done["items"]["succeeded"].as_u64().unwrap();
    assert!(
        succeeded <= before + 1,
        "{succeeded} items ended, {before} had when the cancel came"
    );
    assert_eq!(done["items"]["cancelled"], 12 - succeeded);
    assert_eq!(done["items"]["pending"], 0);
    // The site saw the pages that ended, and none after them.
    let seen = asked(&api, "/slow/").await;
    assert_eq!(seen.len() as u64, succeeded, "{seen:?}");
    let items = api.job_items(&token, &id).await;
    for (item, number) in items.iter().zip(1_u64..) {
        if number <= succeeded {
            assert_eq!(item["state"], "succeeded", "{item}");
        } else {
            assert_eq!(item["state"], "cancelled", "{item}");
            assert_eq!(item["error"], "cancelled");
            // Nothing was fetched for it. The one that waited for its
            // persona when the cancel came had a request already: whoever
            // asks for that is told why there is no page.
            let result = &item["result"];
            if !result.is_null() {
                assert_eq!(result["reason"], "cancelled", "{item}");
                assert_eq!(result["attempts"], json!([]));
            }
        }
    }
    work.stop().await;
    api.shut_down().await;
}

fn hex_hmac(secret: &str, message: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(message.as_bytes());
    let mut hex = String::new();
    for byte in mac.finalize().into_bytes() {
        write!(hex, "{byte:02x}").unwrap();
    }
    hex
}

/// The deliveries a receiver got at a path, in order.
async fn delivered(receiver: &MockServer, at: &str) -> Vec<wiremock::Request> {
    receiver
        .received_requests()
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|request| request.url.path() == at)
        .collect()
}

async fn until_delivered(receiver: &MockServer, at: &str, count: usize) -> Vec<wiremock::Request> {
    for _ in 0..200 {
        let got = delivered(receiver, at).await;
        if got.len() >= count {
            return got;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("{at} did not get {count} deliveries");
}

fn hook_header(request: &wiremock::Request, name: &str) -> String {
    request
        .headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_else(|| panic!("no {name} header"))
        .to_owned()
}

#[tokio::test]
async fn a_webhook_is_signed_and_retried_on_its_schedule() {
    const SECRET: &str = "a-secret-of-the-receivers-0001";
    let receiver = MockServer::start().await;
    let origin = receiver.uri();
    for (at, status) in [("/hooks", 200), ("/down", 500), ("/gone", 410)] {
        Mock::given(method("POST"))
            .and(path(at))
            .respond_with(ResponseTemplate::new(status))
            .mount(&receiver)
            .await;
    }
    Mock::given(method("POST"))
        .and(path("/moved"))
        .respond_with(
            ResponseTemplate::new(307).insert_header("location", format!("{origin}/elsewhere")),
        )
        .mount(&receiver)
        .await;
    let listed = origin.clone();
    let mut api = Api::start_with(1, 149, FAST, move |config| {
        quick(config);
        // The receiver is the operator's own, on this machine.
        config.webhooks.allowed_origins = vec![listed.clone()];
        config.webhooks.private_origins = vec![listed];
    })
    .await;
    pages(&api, "/w", page("A page")).await;
    let token = api.key(&[Scope::Jobs]).await;
    let job_to = |at: &str, progress: Option<u32>| {
        let mut webhook = json!({ "url": format!("{origin}{at}"), "secret": SECRET });
        if let Some(every) = progress {
            webhook["progress_every"] = json!(every);
        }
        json!({
            "type": "batch",
            "urls": urls("/w", 3),
            "defaults": { "level": 1 },
            "webhook": webhook,
        })
    };

    // The sender's clock is the test's: the schedule is observed by moving
    // it. The worker's is the machine's.
    let clock = Arc::new(ManualClock::new(
        Timestamp::now() + jiff::SignedDuration::from_mins(1),
    ));
    let key = api.lab.config.secrets.master_key_bytes().unwrap();
    let sender = WebhookSender::new(
        api.lab.store().clone(),
        api.lab.config.webhooks.clone(),
        CredentialCipher::new(&key),
        clock.clone(),
        Arc::new(DirectTransport::system()),
    );
    let (stop_sender, mut stopped) = tokio::sync::watch::channel(false);
    let sending = tokio::spawn(Arc::clone(&sender).run(async move {
        let _ = stopped.wait_for(|stop| *stop).await;
    }));
    let work = Background::worker_only(&api.state);

    // --- a receiver that answers ------------------------------------------
    let reply = api
        .post(&token, "/v1/jobs", &job_to("/hooks", Some(1)))
        .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let accepted = reply.json();
    let id = accepted["id"].as_str().unwrap().to_owned();
    // Of the webhook the job shows its receiver's host, never the secret.
    assert_eq!(accepted["webhook"]["host"], "127.0.0.1");
    assert_eq!(accepted["webhook"]["progress_every"], 1);
    assert!(!reply.json().to_string().contains(SECRET));
    api.job_until(&token, &id, ended).await;
    let done = api
        .job_until(&token, &id, |job| {
            job["webhook"]["deliveries"]
                .as_array()
                .is_some_and(|deliveries| {
                    deliveries.iter().any(|delivery| {
                        delivery["type"] == "job.completed" && delivery["state"] == "delivered"
                    })
                })
        })
        .await;
    let got = delivered(&receiver, "/hooks").await;
    let (last, earlier) = got.split_last().unwrap();
    assert_eq!(hook_header(last, "x-kage-event"), "job.completed");
    for request in earlier {
        assert_eq!(hook_header(request, "x-kage-event"), "job.progress");
    }
    let mut ids = Vec::new();
    for request in &got {
        let body = String::from_utf8(request.body.clone()).unwrap();
        let timestamp = hook_header(request, "x-kage-timestamp");
        // The signature is what the documentation says it is.
        assert_eq!(
            hook_header(request, "x-kage-signature"),
            format!(
                "sha256={}",
                hex_hmac(SECRET, &format!("{timestamp}.{body}"))
            )
        );
        assert_eq!(timestamp.parse::<i64>().unwrap(), clock.now().as_second());
        assert!(kage_api::jobs::webhook::verify(
            SECRET.as_bytes(),
            &timestamp,
            &body,
            &hook_header(request, "x-kage-signature"),
            clock.now(),
            Duration::from_mins(5),
        ));
        assert_eq!(hook_header(request, "content-type"), "application/json");
        assert!(hook_header(request, "user-agent").starts_with("kage/"));
        // The event is thin: the job as its key sees it, and nothing of
        // what was fetched or by whom.
        let event: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(event["type"], hook_header(request, "x-kage-event"));
        assert_eq!(event["id"], hook_header(request, "x-kage-delivery"));
        assert_eq!(event["job"]["id"], id);
        assert!(event["created_at"].is_string());
        assert!(!body.contains("/w/1") && !body.contains("persona") && !body.contains(SECRET));
        ids.push(hook_header(request, "x-kage-delivery"));
    }
    let event: Value = serde_json::from_slice(&last.body).unwrap();
    assert_eq!(event["job"]["state"], "succeeded");
    assert_eq!(event["job"]["items"]["succeeded"], 3);
    ids.dedup();
    assert_eq!(ids.len(), got.len(), "every event has an id of its own");
    // The delivery log, on the job.
    let log = done["webhook"]["deliveries"].as_array().unwrap();
    let completed = log
        .iter()
        .find(|delivery| delivery["type"] == "job.completed")
        .unwrap();
    assert_eq!(completed["attempts"], 1);
    assert_eq!(completed["last_status"], 200);
    // The sender's clock has stood still since it began (F603).
    let attempted: Timestamp = completed["last_attempt_at"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(attempted.as_second(), clock.now().as_second());
    assert_eq!(completed["next_attempt_at"], Value::Null);

    // --- a receiver that is down ------------------------------------------
    let reply = api.post(&token, "/v1/jobs", &job_to("/down", None)).await;
    let down = reply.json()["id"].as_str().unwrap().to_owned();
    api.job_until(&token, &down, ended).await;
    until_delivered(&receiver, "/down", 1).await;
    let delivery_of = |job: &Value| job["webhook"]["deliveries"][0].clone();
    let steps = [30_u64, 120, 480, 1920, 7680];
    let mut signatures = Vec::new();
    for (retry, base) in (1_u32..).zip(steps) {
        let made = usize::try_from(retry).unwrap();
        let job = api
            .job_until(&token, &down, |job| delivery_of(job)["attempts"] == retry)
            .await;
        let delivery = delivery_of(&job);
        assert_eq!(delivery["type"], "job.completed");
        assert_eq!(delivery["state"], "pending", "{delivery}");
        assert_eq!(delivery["last_status"], 500);
        let next: Timestamp = delivery["next_attempt_at"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        let wait = Duration::try_from(next - clock.now()).unwrap();
        // The event's own wait: the schedule moved by up to a fifth.
        let delivery_id: WebhookDeliveryId = delivery["id"].as_str().unwrap().parse().unwrap();
        let own = retry_wait(&api.lab.config.webhooks, delivery_id, retry, None);
        assert!(
            wait.abs_diff(own) < Duration::from_millis(1),
            "retry {retry}: {wait:?} against {own:?}"
        );
        let base = Duration::from_secs(base);
        assert!(
            wait >= base.mul_f64(0.8) && wait <= base.mul_f64(1.2),
            "retry {retry}: {wait:?} around {base:?}"
        );
        // A second before it is due nothing is sent, however often the
        // sender looks.
        clock.advance(
            jiff::SignedDuration::try_from(wait.checked_sub(Duration::from_secs(1)).unwrap())
                .unwrap(),
        );
        sender.wake();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(delivered(&receiver, "/down").await.len(), made);
        // When it is due, it is.
        clock.advance(jiff::SignedDuration::from_millis(1001));
        sender.wake();
        let got = until_delivered(&receiver, "/down", made + 1).await;
        // The same event, signed anew at the time of the attempt.
        let latest = got.last().unwrap();
        assert_eq!(
            hook_header(latest, "x-kage-delivery"),
            delivery["id"].as_str().unwrap()
        );
        assert_eq!(
            hook_header(latest, "x-kage-timestamp")
                .parse::<i64>()
                .unwrap(),
            clock.now().as_second()
        );
        signatures.push(hook_header(latest, "x-kage-signature"));
    }
    signatures.dedup();
    assert_eq!(signatures.len(), 5);
    // Five retries and no more: the delivery failed, and the log says so.
    let job = api
        .job_until(&token, &down, |job| delivery_of(job)["state"] == "failed")
        .await;
    let delivery = delivery_of(&job);
    assert_eq!(delivery["attempts"], 6);
    assert_eq!(delivery["next_attempt_at"], Value::Null);
    assert_eq!(delivery["last_status"], 500);
    // The job itself is none the worse for it.
    assert_eq!(job["state"], "succeeded");
    // One that waits meanwhile, and whose secret Kage cannot read any more, as
    // after a change of the master key.
    let reply = api
        .post(&token, "/v1/jobs", &job_to("/hooks?unread", None))
        .await;
    let unread = reply.json()["id"].as_str().unwrap().to_owned();
    api.job_until(&token, &unread, ended).await;
    sqlx::query("UPDATE jobs SET webhook_secret = '\\x00' WHERE id = $1::uuid")
        .bind(&unread)
        .execute(api.lab.store().pool())
        .await
        .unwrap();
    // The next event probes the receiver now, after as long as a first retry
    // waits and not after as long as the one before had come to (F602).
    let reply = api
        .post(&token, "/v1/jobs", &job_to("/hooks?after=down", None))
        .await;
    let after = reply.json()["id"].as_str().unwrap().to_owned();
    api.job_until(&token, &after, ended).await;
    let given_up: WebhookDeliveryId = delivery["id"].as_str().unwrap().parse().unwrap();
    let wait = retry_wait(&api.lab.config.webhooks, given_up, 1, None);
    let short = wait.checked_sub(Duration::from_secs(1)).unwrap();
    clock.advance(jiff::SignedDuration::try_from(short).unwrap());
    sender.wake();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let job = api.get(&token, &format!("/v1/jobs/{after}")).await.json();
    assert_eq!(delivery_of(&job)["attempts"], 0);
    clock.advance(jiff::SignedDuration::from_millis(1001));
    sender.wake();
    let job = api
        .job_until(&token, &after, |job| {
            delivery_of(job)["state"] == "delivered"
        })
        .await;
    assert_eq!(delivery_of(&job)["attempts"], 1);
    // The unreadable one was due before it and failed. The receiver was not
    // asked, so nothing waited for that (F656).
    let job = api.get(&token, &format!("/v1/jobs/{unread}")).await.json();
    assert_eq!(delivery_of(&job)["state"], "failed");
    assert_eq!(delivery_of(&job)["last_error"], "secret_unreadable");
    clock.advance(jiff::SignedDuration::from_hours(12));
    sender.wake();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(delivered(&receiver, "/down").await.len(), 6);

    // --- a receiver that is gone, and one that points elsewhere -----------
    let reply = api.post(&token, "/v1/jobs", &job_to("/gone", None)).await;
    let gone = reply.json()["id"].as_str().unwrap().to_owned();
    let job = api
        .job_until(&token, &gone, |job| delivery_of(job)["state"] == "failed")
        .await;
    assert_eq!(delivery_of(&job)["attempts"], 1);
    assert_eq!(delivery_of(&job)["last_status"], 410);
    assert_eq!(delivered(&receiver, "/gone").await.len(), 1);

    // What is gone for one job is not for the others: the next event goes to
    // the same receiver at once, though the clock stands still (F602).
    let reply = api.post(&token, "/v1/jobs", &job_to("/moved", None)).await;
    let moved = reply.json()["id"].as_str().unwrap().to_owned();
    api.job_until(&token, &moved, ended).await;
    until_delivered(&receiver, "/moved", 1).await;
    // A redirect is a failure: nobody checked where it points.
    let job = api
        .job_until(&token, &moved, |job| delivery_of(job)["attempts"] == 1)
        .await;
    assert_eq!(delivery_of(&job)["last_status"], 307);
    assert_eq!(delivery_of(&job)["state"], "pending");
    assert_eq!(delivered(&receiver, "/elsewhere").await.len(), 0);

    // After a failure the receiver is left alone for a while: the next
    // event waits behind it without spending an attempt.
    let reply = api
        .post(&token, "/v1/jobs", &job_to("/hooks?after=moved", None))
        .await;
    let behind = reply.json()["id"].as_str().unwrap().to_owned();
    api.job_until(&token, &behind, ended).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let job = api.get(&token, &format!("/v1/jobs/{behind}")).await.json();
    assert_eq!(delivery_of(&job)["attempts"], 0);

    let _ = stop_sender.send(true);
    sending.await.unwrap();
    work.stop().await;
    api.shut_down().await;
}

/// What a webhook says about progress is stored beside the request a job
/// was accepted with, and every kind of job is read back from there (F46):
/// a flow, a batch and a crawl that ask for `job.progress` are worked like
/// those that do not, and each reports its progress.
#[tokio::test]
async fn a_job_that_reports_its_progress_is_worked_whatever_its_kind() {
    const SECRET: &str = "a secret of the receivers own";
    let receiver = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/hooks"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&receiver)
        .await;
    let origin = receiver.uri();
    let listed = origin.clone();
    let mut api = Api::start_with(2, 149, BROWSER_FAST, move |config| {
        quick(config);
        config.webhooks.allowed_origins = vec![listed.clone()];
        config.webhooks.private_origins = vec![listed];
    })
    .await;
    // A site of three pages: a listing and the two pages it links to.
    pages(&api, "/k", page("A page")).await;
    let listing = "<!DOCTYPE html><html><head><title>Listing</title></head><body><main>\
                   <p>Two pages are listed here, one after the other, for whoever reads on.</p>\
                   <p><a href=\"/k/1\">the first</a></p><p><a href=\"/k/2\">the second</a></p>\
                   </main></body></html>";
    Mock::given(method("GET"))
        .and(path("/k"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(listing, "text/html; charset=utf-8"))
        .mount(&api.lab.site)
        .await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let webhook =
        json!({ "url": format!("{origin}/hooks"), "secret": SECRET, "progress_every": 1 });
    let jobs = [
        (
            "flow",
            json!({
                "type": "flow",
                "level": 3,
                "actions": [
                    { "action": "goto", "url": Api::url("/start") },
                    { "action": "extract", "include": ["dom"] },
                ],
                "webhook": webhook,
            }),
            3,
        ),
        (
            "batch",
            json!({
                "type": "batch",
                "urls": urls("/k", 3),
                "defaults": { "level": 1 },
                "webhook": webhook,
            }),
            3,
        ),
        (
            "crawl",
            json!({
                "type": "crawl",
                "seeds": [Api::url("/k")],
                "defaults": { "level": 1, "include": ["headers"] },
                "webhook": webhook,
            }),
            3,
        ),
    ];
    let work = api.work();

    for (kind, body, items) in jobs {
        let reply = api.post(&token, "/v1/jobs", &body).await;
        assert_eq!(
            reply.status,
            StatusCode::CREATED,
            "{kind}: {:?}",
            reply.json()
        );
        let accepted = reply.json();
        assert_eq!(accepted["type"], kind);
        assert_eq!(accepted["webhook"]["progress_every"], 1, "{kind}");
        let id = accepted["id"].as_str().unwrap().to_owned();

        // The job is worked to its end, every item of it.
        let done = api.job_until(&token, &id, ended).await;
        assert_eq!(done["state"], "succeeded", "{kind}: {done}");
        assert_eq!(done["items"]["succeeded"], items, "{kind}: {done}");
        for item in api.job_items(&token, &id).await {
            assert_eq!(item["state"], "succeeded", "{kind}: {item}");
            assert_eq!(item["error"], Value::Null, "{kind}: {item}");
        }

        // Its end reached the receiver, and before that its progress was
        // queued: an event the next one overtook counts, it was reported.
        let done = api
            .job_until(&token, &id, |job| {
                job["webhook"]["deliveries"]
                    .as_array()
                    .is_some_and(|deliveries| {
                        deliveries.iter().any(|delivery| {
                            delivery["type"] == "job.completed" && delivery["state"] == "delivered"
                        })
                    })
            })
            .await;
        let events: Vec<&str> = done["webhook"]["deliveries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|delivery| delivery["type"].as_str().unwrap())
            .collect();
        assert!(
            events.contains(&"job.progress"),
            "{kind}: no progress among {events:?}"
        );
        // The end follows the last item of a batch in place of a progress; a
        // crawl reports its last page as well (F712).
        let progress = events.iter().filter(|event| **event == "job.progress");
        match kind {
            "batch" => assert_eq!(progress.count(), 2, "{events:?}"),
            "crawl" => assert_eq!(progress.count(), 3, "{events:?}"),
            // Its items may end several at a time.
            _ => assert!(progress.count() <= 2, "{events:?}"),
        }
        assert_eq!(
            events
                .iter()
                .filter(|event| **event == "job.completed")
                .count(),
            1,
            "{kind}: {events:?}"
        );
    }

    work.stop().await;
    api.shut_down().await;
}

/// A receiver of the operator's own on this machine that takes what it is
/// sent, an API that may post to it, and a job's `webhook` for it that asks for
/// the progress of every page.
async fn with_receiver(change: impl FnOnce(&mut Config)) -> (Api, MockServer, Value) {
    let receiver = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/hooks"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&receiver)
        .await;
    let origin = receiver.uri();
    let webhook = json!({
        "url": format!("{origin}/hooks"), "secret": "a secret of the receivers own",
        "progress_every": 1,
    });
    let api = Api::start_with(2, 149, FAST, |config| {
        quick(config);
        config.webhooks.allowed_origins = vec![origin.clone()];
        config.webhooks.private_origins = vec![origin];
        change(config);
    })
    .await;
    (api, receiver, webhook)
}

/// The database is away for the event of a page that has just ended: the job
/// is not given back for it, and the event is stored once the database is back.
#[tokio::test]
async fn a_progress_event_outlasts_a_database_that_is_away() {
    let (mut api, _receiver, webhook) = with_receiver(|_| ()).await;
    pages(&api, "/told", page("Told")).await;
    refuse_one(&api, "webhook_deliveries", NOT_NOW).await;
    let token = api.key(&[Scope::Jobs]).await;
    let mut order = batch_of(&urls("/told", 3));
    order["webhook"] = webhook;
    let reply = api.post(&token, "/v1/jobs", &order).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();
    let done = api.job_until(&token, &id, ended_or_given_back).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    let told: Vec<String> =
        sqlx::query_scalar("SELECT event FROM webhook_deliveries ORDER BY created_at, id")
            .fetch_all(api.lab.store().pool())
            .await
            .unwrap();
    assert_eq!(told, ["job.progress", "job.progress", "job.completed"]);
    assert_eq!(tried(&api, "webhook_deliveries").await, 4);
    work.stop().await;
    api.shut_down().await;
}

/// A transport that panics the first time, as nothing in Kage is known to.
#[derive(Debug, Default)]
struct PanicsOnce(std::sync::atomic::AtomicBool);

#[async_trait::async_trait]
impl Transport for PanicsOnce {
    async fn post(&self, outgoing: &Outgoing) -> Result<Answer, SendError> {
        let before = self.0.swap(true, std::sync::atomic::Ordering::SeqCst);
        assert!(before, "this delivery panics, as this test wants");
        DirectTransport::system().post(outgoing).await
    }
}

/// A delivery that fails inside Kage does not keep its receiver from the next
/// one, and is made again itself, a first retry's wait later.
#[tokio::test]
async fn a_delivery_that_panics_holds_no_other_up() {
    let (mut api, receiver, mut webhook) = with_receiver(|_| ()).await;
    webhook.as_object_mut().unwrap().remove("progress_every");
    pages(&api, "/hooked", page("Hooked")).await;
    let token = api.key(&[Scope::Jobs]).await;
    let work = Background::start(&api.state, Arc::new(PanicsOnce::default()));
    let mut jobs = Vec::new();
    for number in 1..=2 {
        let mut order = batch_of(&[Api::url(&format!("/hooked/{number}"))]);
        order["webhook"] = webhook.clone();
        let reply = api.post(&token, "/v1/jobs", &order).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
        let id = reply.json()["id"].as_str().unwrap().to_owned();
        let tried = |job: &Value| job["webhook"]["deliveries"][0]["attempts"] == 1;
        jobs.push(api.job_until(&token, &id, tried).await);
    }
    let [first, second] = [0, 1].map(|of| &jobs[of]["webhook"]["deliveries"][0]);
    assert_eq!(first["state"], "pending", "{first}");
    assert_eq!(first["last_error"], "internal", "{first}");
    assert!(first["next_attempt_at"].is_string(), "{first}");
    assert_eq!(second["state"], "delivered", "{second}");
    assert_eq!(delivered(&receiver, "/hooks").await.len(), 1);
    work.stop().await;
    api.shut_down().await;
}

/// F364: the event of a job's end cannot be stored. The job has not ended
/// then; the next claim ends it and reports it, and nothing is fetched
/// again.
#[tokio::test]
async fn a_job_whose_event_could_not_be_stored_ends_and_reports_at_the_next_claim() {
    let receiver = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/hooks"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&receiver)
        .await;
    let origin = receiver.uri();
    let listed = origin.clone();
    let mut api = Api::start_with(2, 149, BROWSER_FAST, move |config| {
        quick(config);
        config.webhooks.allowed_origins = vec![listed.clone()];
        config.webhooks.private_origins = vec![listed];
    })
    .await;
    pages(&api, "/e", page("A page")).await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let pool = api.lab.store().pool().clone();
    for statement in [
        "CREATE SEQUENCE ends",
        "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN
             IF nextval('ends') = 1 THEN RAISE EXCEPTION 'refused'; END IF;
             RETURN NEW;
         END $$",
        "CREATE TRIGGER refuse BEFORE INSERT ON webhook_deliveries
         FOR EACH ROW WHEN (NEW.event <> 'job.progress') EXECUTE FUNCTION refuse()",
    ] {
        sqlx::query(statement).execute(&pool).await.unwrap();
    }
    let webhook = json!({ "url": format!("{origin}/hooks"), "secret": "a secret of its own" });
    let mut told_of_steps = webhook.clone();
    told_of_steps["progress_every"] = json!(1);
    // The deliveries of a job, or what the receiver got, without its progress.
    let ends = |events: &Value| -> Vec<Value> {
        let events = events.as_array().unwrap().iter();
        events
            .filter(|event| event["type"] != "job.progress")
            .cloned()
            .collect()
    };
    let defaults = json!({ "level": 1 });
    let jobs = [
        (
            json!({ "type": "batch", "urls": [Api::url("/e/1")], "defaults": defaults,
                    "webhook": webhook }),
            ("succeeded", Value::Null),
        ),
        (
            json!({ "type": "crawl", "seeds": [Api::url("/e/2")], "defaults": defaults,
                    "webhook": webhook }),
            ("succeeded", Value::Null),
        ),
        // Fails as a whole: it cannot be planned any more.
        (
            json!({ "type": "flow", "level": 3, "webhook": told_of_steps,
                    "actions": [{ "action": "goto", "url": Api::url("/start") }] }),
            ("failed", json!("validation_failed")),
        ),
    ];
    for (body, (state, error)) in &jobs {
        sqlx::query("ALTER SEQUENCE ends RESTART")
            .execute(&pool)
            .await
            .unwrap();
        let accepted = api.post(&token, "/v1/jobs", body).await.json();
        let id = accepted["id"].as_str().unwrap().to_owned();
        if *state == "failed" {
            sqlx::query(
                "UPDATE jobs SET spec = jsonb_set(spec, '{timeout_ms}', '999999999')
                 WHERE id = $1::uuid",
            )
            .bind(&id)
            .execute(&pool)
            .await
            .unwrap();
        }
        let work = api.work();
        let given_back = api
            .job_until(&token, &id, |job| {
                ended(job) || job["paused"]["reason"] == "error"
            })
            .await;
        assert_eq!(given_back["state"], "paused", "{given_back}");
        assert_eq!(given_back["items"]["pending"], 0, "{given_back}");
        assert!(
            ends(&given_back["webhook"]["deliveries"]).is_empty(),
            "{given_back}"
        );

        sqlx::query(
            "UPDATE jobs SET paused_until = now() - interval '1 second' WHERE id = $1::uuid",
        )
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
        // An answer reads the job before its deliveries: the event of an end
        // can be in one that still shows the job as it was before.
        let done = api
            .job_until(&token, &id, |job| {
                ended(job)
                    && ends(&job["webhook"]["deliveries"])
                        .iter()
                        .any(|event| event["state"] == "delivered")
            })
            .await;
        assert_eq!((&done["state"], &done["error"]), (&json!(state), error));
        assert_eq!(done["items"]["total"], given_back["items"]["total"]);
        assert_eq!(ends(&done["webhook"]["deliveries"]).len(), 1, "{done}");
        work.stop().await;
    }
    // The flow's progress does not say what its end says.
    let progress: Vec<Option<String>> = sqlx::query_scalar(
        "SELECT body::jsonb #>> '{job,error}' FROM webhook_deliveries
         WHERE event = 'job.progress'",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(progress, [None]);
    // One event for each job, which says how it ended; one visit a page.
    let requests = receiver.received_requests().await.unwrap();
    let bodies = requests
        .iter()
        .map(|event| serde_json::from_slice::<Value>(&event.body).unwrap());
    let events = ends(&bodies.collect());
    assert_eq!(events.len(), jobs.len());
    for (event, (body, (state, error))) in events.iter().zip(&jobs) {
        let named = if *state == "failed" {
            "job.failed"
        } else {
            "job.completed"
        };
        assert_eq!(event["type"], named, "{event}");
        let job = &event["job"];
        assert_eq!((&job["state"], &job["error"]), (&json!(state), error));
        assert_eq!(job["crawl"].is_object(), body["type"] == "crawl", "{event}");
    }
    let visits: i64 = sqlx::query_scalar("SELECT count(*) FROM attempts")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(visits, 2);
    api.shut_down().await;
}

#[tokio::test]
async fn a_fetch_that_overflowed_is_a_job_and_its_result_is_there_after_a_restart() {
    // One block pauses the site for a few seconds.
    let rules = "defaults: { pacing: fast, active_hours: ignore, \
                 breaker_threshold: 1, breaker_pause: 3s, retries: 2 }\ndomains: {}\n";
    let mut api = Api::start_with(2, 149, rules, |config| {
        quick(config);
        config.scheduler.sync_wall_time = HumanDuration::new(Duration::from_millis(300));
    })
    .await;
    let token = api.key(&[Scope::Fetch, Scope::Jobs]).await;
    // The first visitor is turned away, slowly; whoever comes later is
    // served.
    Mock::given(method("GET"))
        .and(path("/slow"))
        .respond_with(
            ResponseTemplate::new(403)
                .set_delay(Duration::from_millis(900))
                .set_body_raw(
                    "<html><head><title>Attention Required! | Cloudflare</title></head>\
                     <body><h1>Sorry, you have been blocked</h1>\
                     <p>You are unable to access this site. Cloudflare Ray ID: 8f1</p></body></html>",
                    "text/html; charset=utf-8",
                ),
        )
        .up_to_n_times(1)
        .mount(&api.lab.site)
        .await;
    Mock::given(method("GET"))
        .and(path("/slow"))
        .respond_with(page("Slow"))
        .mount(&api.lab.site)
        .await;

    let reply = api
        .post(
            &token,
            "/v1/fetch",
            &json!({ "url": Api::url("/slow"), "level": 1 }),
        )
        .await;

    // It outlasted the wall time: a job carries it on from here.
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{:?}", reply.json());
    let accepted = reply.json();
    let request = accepted["id"].as_str().unwrap().to_owned();
    let job = accepted["job_id"].as_str().unwrap().to_owned();
    let seen = api.get(&token, &format!("/v1/jobs/{job}")).await.json();
    assert_eq!(seen["type"], "batch");
    assert_eq!(seen["origin"], "sync_overflow");
    assert_eq!(seen["items"]["total"], 1);
    assert_eq!(seen["visitors"], Value::Null);
    let waiting = api.get(&token, &format!("/v1/results/{request}")).await;
    assert_eq!(waiting.status, StatusCode::ACCEPTED);
    assert_eq!(waiting.json()["job_id"], job);

    // Its attempt was blocked and the site is paused: the fetch is not
    // answered with an error, it waits as a job waits, in the store.
    let paused = api
        .job_until(&token, &job, |job| job["state"] == "paused")
        .await;
    assert_eq!(paused["paused"]["reason"], "domain_paused");
    assert!(paused["paused"]["until"].is_string());
    let items = api.job_items(&token, &job).await;
    assert_eq!(items[0]["state"], "queued");
    assert_eq!(items[0]["request_id"], request);
    assert!(items[0]["not_before"].is_string());
    assert_eq!(asked(&api, "/slow").await.len(), 1);
    let waiting = api.get(&token, &format!("/v1/results/{request}")).await;
    assert_eq!(waiting.status, StatusCode::ACCEPTED);

    // The server is gone and another one starts over the same store, with
    // nothing in memory: its worker takes the job up when the pause is
    // over, under the same request.
    let restarted = api.restarted_state();
    let router = kage_api::router(restarted.clone());
    let work = Background::start(&restarted, Arc::new(DirectTransport::system()));
    let mut done = Value::Null;
    for _ in 0..400 {
        done = ask(
            &router,
            common::request(Method::GET, &format!("/v1/jobs/{job}"), Some(&token), None),
        )
        .await
        .json();
        if ended(&done) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(done["state"], "succeeded", "{done}");
    let result = ask(
        &router,
        common::request(
            Method::GET,
            &format!("/v1/results/{request}"),
            Some(&token),
            None,
        ),
    )
    .await;
    assert_eq!(result.status, StatusCode::OK, "{:?}", result.json());
    let result = result.json();
    assert_eq!(result["state"], "finished");
    assert_eq!(result["outcome"], "ok");
    assert_eq!(result["id"], request);
    assert!(
        result["raw_body"]
            .as_str()
            .unwrap()
            .contains("<h1>Slow</h1>")
    );
    // Both attempts are the request's: the one that was blocked before the
    // restart and the one that was served after it, by another household.
    let attempts = api
        .lab
        .store()
        .attempts()
        .list_for_request(request.parse().unwrap())
        .await
        .unwrap();
    assert_eq!(attempts.len(), 2, "{attempts:?}");
    assert!(attempts[0].outcome.is_block());
    assert!(attempts[1].outcome.is_success());
    assert!(attempts.iter().all(|attempt| attempt.persona_id.is_some()));
    assert_ne!(attempts[0].persona_id, attempts[1].persona_id);
    // A block at level 1 is the next persona's turn on the http path,
    // never a browser's.
    assert!(
        attempts
            .iter()
            .all(|attempt| attempt.render == Render::Http),
        "{attempts:?}"
    );
    assert!(
        api.lab
            .chromium
            .with(|sidecar| sidecar.navigated.is_empty())
    );
    assert_eq!(asked(&api, "/slow").await.len(), 2);
    let items = api.job_items(&token, &job).await;
    assert_eq!(items[0]["state"], "succeeded");
    assert_eq!(items[0]["request_id"], request);
    work.stop().await;
    api.shut_down().await;
}

#[tokio::test]
async fn a_carried_fetch_that_is_being_read_when_the_server_stops_is_finished_and_asked_for_once() {
    let rules = "defaults: { pacing: fast, active_hours: ignore }\ndomains: {}\n";
    let mut api = Api::start_with(2, 149, rules, |config| {
        quick(config);
        config.scheduler.sync_wall_time = HumanDuration::new(Duration::from_millis(300));
    })
    .await;
    let token = api.key(&[Scope::Fetch, Scope::Jobs]).await;
    // A page that takes its time.
    Mock::given(method("GET"))
        .and(path("/slow"))
        .respond_with(page("Slow").set_delay(Duration::from_millis(1500)))
        .mount(&api.lab.site)
        .await;
    let work = Background::worker_only(&api.state);

    let reply = api
        .post(
            &token,
            "/v1/fetch",
            &json!({ "url": Api::url("/slow"), "level": 1 }),
        )
        .await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{:?}", reply.json());
    let request: RequestId = reply.json()["id"].as_str().unwrap().parse().unwrap();
    let job: JobId = reply.json()["job_id"].as_str().unwrap().parse().unwrap();

    // The server is told to stop while the page is being read, more than a
    // second before the site answers: it waits for the page instead of
    // cutting it (follow-up F39).
    work.stop().await;

    // What the store says now is what a server that starts again finds:
    // the fetch has ended with its page, by the one attempt that got it,
    // and its job with it.
    let store = api.lab.store();
    let attempts = store.attempts().list_for_request(request).await.unwrap();
    assert_eq!(attempts.len(), 1, "{attempts:?}");
    assert!(attempts[0].outcome.is_success(), "{attempts:?}");
    assert_eq!(attempts[0].reason, None);
    let stored = store.results().get_by_request(request).await.unwrap();
    assert_eq!(stored.map(|record| record.outcome), Some(Outcome::Ok));
    let ended = store.jobs().get(job).await.unwrap().unwrap();
    assert_eq!(ended.state, JobState::Succeeded);
    assert_eq!(asked(&api, "/slow").await.len(), 1);

    // Another server over the same store has nothing to take up, also
    // once the first one's lease has run out: the site is not asked for
    // the page a second time.
    let restarted = api.restarted_state();
    let again = Background::worker_only(&restarted);
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(asked(&api, "/slow").await.len(), 1);
    let result = api.get(&token, &format!("/v1/results/{request}")).await;
    assert_eq!(result.status, StatusCode::OK, "{:?}", result.json());
    assert_eq!(result.json()["outcome"], "ok");
    assert_eq!(result.json()["attempts"].as_array().unwrap().len(), 1);
    again.stop().await;
    api.shut_down().await;
}

/// The planner's review of lock-02: a server that may have lost its
/// database's lock does not finish the page under way within
/// `jobs.wind_down` (150 s by default, past when Postgres gives the lock
/// to another server, which claims the same item once its lease runs out):
/// it cuts it at once and writes it down as cut.
#[tokio::test]
async fn a_server_that_may_have_lost_its_lock_cuts_the_page_under_way_at_once() {
    let rules = "defaults: { pacing: fast, active_hours: ignore }\ndomains: {}\n";
    let mut api = Api::start_with(2, 149, rules, |config| {
        quick(config);
        config.scheduler.sync_wall_time = HumanDuration::new(Duration::from_millis(300));
    })
    .await;
    let token = api.key(&[Scope::Fetch, Scope::Jobs]).await;
    Mock::given(method("GET"))
        .and(path("/slow"))
        .respond_with(page("Slow").set_delay(Duration::from_secs(5)))
        .mount(&api.lab.site)
        .await;
    let work = Background::worker_only(&api.state);
    let reply = api
        .post(
            &token,
            "/v1/fetch",
            &json!({ "url": Api::url("/slow"), "level": 1 }),
        )
        .await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{:?}", reply.json());
    let request: RequestId = reply.json()["id"].as_str().unwrap().parse().unwrap();

    // Stopped for its lock while the page is being read, seconds before
    // the site answers.
    let stopping = std::time::Instant::now();
    api.state.stop_at_once();
    work.stop().await;
    assert!(
        stopping.elapsed() < Duration::from_secs(3),
        "{:?}",
        stopping.elapsed()
    );
    let attempts = api
        .lab
        .store()
        .attempts()
        .list_for_request(request)
        .await
        .unwrap();
    assert_eq!(attempts.len(), 1, "{attempts:?}");
    assert_eq!(
        attempts[0].reason.as_deref(),
        Some("interrupted"),
        "{attempts:?}"
    );
    api.shut_down().await;
}

/// F267: a server that stopped at a signal waits for the page under way
/// (`jobs.wind_down`, 150 s by default). When it loses its database's lock
/// meanwhile, that wait ends and the page is cut at once.
#[tokio::test]
async fn a_wind_down_under_way_is_cut_when_the_lock_is_lost() {
    let rules = "defaults: { pacing: fast, active_hours: ignore }\ndomains: {}\n";
    let mut api = Api::start_with(2, 149, rules, |config| {
        quick(config);
        config.scheduler.sync_wall_time = HumanDuration::new(Duration::from_millis(300));
        config.jobs.wind_down = HumanDuration::new(Duration::from_secs(150));
    })
    .await;
    let token = api.key(&[Scope::Fetch, Scope::Jobs]).await;
    Mock::given(method("GET"))
        .and(path("/slow"))
        .respond_with(page("Slow").set_delay(Duration::from_secs(8)))
        .mount(&api.lab.site)
        .await;
    let work = Background::worker_only(&api.state);
    let reply = api
        .post(
            &token,
            "/v1/fetch",
            &json!({ "url": Api::url("/slow"), "level": 1 }),
        )
        .await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{:?}", reply.json());
    let request: RequestId = reply.json()["id"].as_str().unwrap().parse().unwrap();

    // The wind-down began before the lock was lost, and still waits then.
    let state = api.state.clone();
    let lost = async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        state.stop_at_once();
        std::time::Instant::now()
    };
    let ((), lost_at) = tokio::join!(work.stop(), lost);
    assert!(
        lost_at.elapsed() < Duration::from_secs(3),
        "{:?}",
        lost_at.elapsed()
    );
    let attempts = api
        .lab
        .store()
        .attempts()
        .list_for_request(request)
        .await
        .unwrap();
    assert_eq!(attempts.len(), 1, "{attempts:?}");
    assert_eq!(
        attempts[0].reason.as_deref(),
        Some("interrupted"),
        "{attempts:?}"
    );
    api.shut_down().await;
}

/// F249: the lease is the fencing token. A runner whose lease another
/// claim took while its page was being read writes nothing of the job when
/// the page comes back: the item stays as the new holder found it, the job
/// stays the new holder's, and the runner gives nothing back (no pause for
/// `error`, no retry), so that two workers never write one job.
#[tokio::test]
async fn a_runner_whose_lease_was_taken_over_writes_nothing_of_the_job() {
    let rules = "defaults: { pacing: fast, active_hours: ignore }\ndomains: {}\n";
    let mut api = Api::start_with(2, 149, rules, |config| {
        quick(config);
        // No renewal comes between: the takeover is the test's, not the
        // clock's.
        config.jobs.lease = HumanDuration::new(Duration::from_mins(10));
    })
    .await;
    let token = api.key(&[Scope::Jobs]).await;
    Mock::given(method("GET"))
        .and(path("/held/1"))
        .respond_with(page("Held").set_delay(Duration::from_millis(1500)))
        .mount(&api.lab.site)
        .await;
    let work = Background::worker_only(&api.state);
    let reply = api
        .post(
            &token,
            "/v1/jobs",
            &json!({
                "type": "batch",
                "urls": [Api::url("/held/1")],
                "defaults": { "level": 1 },
            }),
        )
        .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id: JobId = reply.json()["id"].as_str().unwrap().parse().unwrap();
    while asked(&api, "/held").await.is_empty() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // The page is being read. Another worker claims the job as if the
    // runner's lease had run out (its own clock, ten minutes on).
    let store = api.lab.store();
    let later = Timestamp::now() + jiff::SignedDuration::from_mins(11);
    let other = uuid::Uuid::now_v7();
    let claimed = store
        .jobs()
        .claim(
            other,
            later,
            later + jiff::SignedDuration::from_mins(10),
            10,
            &[],
        )
        .await
        .unwrap();
    assert_eq!(
        claimed.iter().map(|job| job.id).collect::<Vec<_>>(),
        [id],
        "the job is the other worker's"
    );
    // The page comes back, and the runner is done with the job.
    while count(&api, "results").await == 0 {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    work.stop().await;

    // The runner wrote nothing of it: the item is as the other worker
    // found it, the job is the other worker's and not given back.
    let items = store.job_items().list(id, None, 10).await.unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].state, JobItemState::Running, "{items:?}");
    assert_eq!(items[0].finished_at, None);
    let job = store.jobs().get(id).await.unwrap().unwrap();
    assert_eq!(job.state, JobState::Running, "{job:?}");
    assert_eq!((job.items_succeeded, job.items_failed), (0, 0));
    assert_eq!(job.paused_reason, None, "{job:?}");
    assert_eq!(job.finished_at, None);
    let holder: Option<uuid::Uuid> = sqlx::query_scalar("SELECT worker FROM jobs WHERE id = $1")
        .bind(id.as_uuid())
        .fetch_one(store.pool())
        .await
        .unwrap();
    assert_eq!(holder, Some(other));
    // The site was asked once: the page the other worker takes up is
    // found stored under the item's request.
    assert_eq!(asked(&api, "/held").await.len(), 1);
    api.shut_down().await;
}

/// Review of #113 (F249): a claim that takes a job over while the
/// runner that lost it still has a page under way runs the page's request
/// again, and the two write its record at the same time. Here the lost
/// runner's attempt (and, when `with_result`, its result) is written
/// while the holder's page is being read, so that the holder's attempt
/// meets it. Returns the item once it ended or waits, the results of its
/// request and its attempts (number, reason).
///
/// `taken_up`: the item's request id is stored before the worker runs it,
/// as for an item a claim takes over (review of #113's second round: only
/// such an item's record may be written by another worker; a request the
/// run minted itself that meets a record is no other worker's).
async fn written_meanwhile(with_result: bool, taken_up: bool) -> Meanwhile {
    let mut api = Api::start_with(2, 149, FAST, quick).await;
    pages(
        &api,
        "/twice",
        page("Twice").set_delay(Duration::from_millis(1500)),
    )
    .await;
    let token = api.key(&[Scope::Jobs]).await;
    let reply = api
        .post(
            &token,
            "/v1/jobs",
            &json!({ "type": "batch", "urls": [Api::url("/twice/1")], "defaults": { "level": 1 } }),
        )
        .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id: JobId = reply.json()["id"].as_str().unwrap().parse().unwrap();
    let store = api.lab.store();
    if taken_up {
        sqlx::query("UPDATE job_items SET request_id = $1 WHERE job_id = $2")
            .bind(uuid::Uuid::now_v7())
            .bind(id.as_uuid())
            .execute(store.pool())
            .await
            .unwrap();
    }
    let work = api.work();
    while asked(&api, "/twice").await.is_empty() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let request = store.job_items().list(id, None, 10).await.unwrap()[0]
        .request_id
        .unwrap();
    // The other runner's first attempt of the request, and its result.
    let persona: uuid::Uuid = sqlx::query_scalar("SELECT id FROM personas LIMIT 1")
        .fetch_one(store.pool())
        .await
        .unwrap();
    let now = Timestamp::now();
    store
        .attempts()
        .insert(&Attempt {
            id: AttemptId::new(),
            request_id: request,
            n: 1,
            persona_id: Some(PersonaId::from_uuid(persona)),
            engine: Some(Engine::Chromium),
            exit: None,
            render: Render::Browser,
            started_at: now,
            finished_at: now,
            status: Some(200),
            final_url: None,
            redirects: Vec::new(),
            truncated: false,
            outcome: Outcome::Ok,
            block: None,
            timing: Timing::default(),
            seed: None,
            reason: None,
            patience_ms: None,
            is_final: false,
        })
        .await
        .unwrap();
    if with_result {
        store
            .results()
            .insert(&FetchRecord {
                id: ResultId::new(),
                request_id: request,
                outcome: Outcome::Ok,
                status: Some(200),
                headers: Vec::new(),
                final_url: None,
                redirects: Vec::new(),
                truncated: false,
                extract: None,
                xhr: None,
                artifacts: Vec::new(),
                persona: None,
                block: None,
                cached: false,
                cached_at: None,
                reason: Some("the other runner".to_owned()),
                visit: Visit::default(),
                reading: None,
                created_at: now,
            })
            .await
            .unwrap();
    }
    // Until the item ended or was put back to wait, for 15 s at most.
    let mut item = None;
    for _ in 0..150 {
        let now = store
            .job_items()
            .list(id, None, 10)
            .await
            .unwrap()
            .remove(0);
        let settled = now.state != JobItemState::Running
            && (now.state != JobItemState::Queued || now.not_before.is_some());
        item = Some(now);
        if settled {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let results: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT outcome, reason FROM results WHERE request_id = $1")
            .bind(request.as_uuid())
            .fetch_all(store.pool())
            .await
            .unwrap();
    let attempts: Vec<(i32, Option<String>)> =
        sqlx::query_as("SELECT n, reason FROM attempts WHERE request_id = $1 ORDER BY n")
            .bind(request.as_uuid())
            .fetch_all(store.pool())
            .await
            .unwrap();
    work.stop().await;
    api.shut_down().await;
    Meanwhile {
        item: item.unwrap(),
        results,
        attempts,
    }
}

/// What [`written_meanwhile`] found.
struct Meanwhile {
    item: JobItem,
    results: Vec<(String, Option<String>)>,
    attempts: Vec<(i32, Option<String>)>,
}

/// Review of #113 (F249): the other runner's result is the request's
/// record, and the item ends from it. Before, the holder's attempt met
/// the other's and the item was written `failed` `internal`, beside a
/// result that said `ok`.
#[tokio::test]
async fn an_item_whose_request_was_ended_elsewhere_meanwhile_ends_from_its_result() {
    let Meanwhile {
        item,
        results,
        attempts,
    } = written_meanwhile(true, true).await;
    assert_eq!(item.state, JobItemState::Succeeded, "{item:?}");
    assert_eq!(item.outcome, Some(Outcome::Ok), "{item:?}");
    assert_eq!(item.error, None, "{item:?}");
    // The record is the other runner's, alone.
    assert_eq!(
        results,
        [("ok".to_owned(), Some("the other runner".to_owned()))]
    );
    // Review of #113's third round: the record keeps the other runner's
    // attempt; the holder's visit is logged, not stored, so that neither
    // takes the number the other writes next.
    assert_eq!(attempts.iter().map(|(n, _)| *n).collect::<Vec<_>>(), [1]);
}

/// Review of #113 (F249): with no result yet, the request is still under
/// way elsewhere: the item waits (`request_under_way`) to be taken up
/// again from the attempts written, never failed.
#[tokio::test]
async fn an_item_whose_request_is_under_way_elsewhere_waits() {
    let Meanwhile {
        item,
        results,
        attempts,
    } = written_meanwhile(false, true).await;
    assert_eq!(item.state, JobItemState::Queued, "{item:?}");
    assert!(item.not_before.is_some(), "{item:?}");
    assert_eq!(item.error, None, "{item:?}");
    assert!(results.is_empty(), "{results:?}");
    assert_eq!(attempts.iter().map(|(n, _)| *n).collect::<Vec<_>>(), [1]);
}

/// Review of #113's second round: a request the run minted itself is no
/// other worker's, and a record of it met meanwhile is no reason to wait:
/// the item fails `internal`, as any write the database refuses.
#[tokio::test]
async fn an_item_whose_own_new_request_meets_a_record_fails() {
    let Meanwhile { item, .. } = written_meanwhile(false, false).await;
    assert_eq!(item.state, JobItemState::Failed, "{item:?}");
    assert_eq!(item.error.as_deref(), Some("internal"), "{item:?}");
}

/// The rows a job and its items have in the database, asked over a pool of
/// the test's own: the server's store may be fenced.
async fn job_rows(url: &str) -> Vec<String> {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(url)
        .await
        .unwrap();
    let mut rows: Vec<String> = sqlx::query_scalar(
        "SELECT concat_ws(' ', 'job', id, state, worker, lease_until, items_failed, \
                items_succeeded, finished_at) FROM jobs",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let items: Vec<String> = sqlx::query_scalar(
        "SELECT concat_ws(' ', 'item', id, state, error, claims, not_before, finished_at) \
         FROM job_items",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    rows.extend(items);
    rows.sort();
    pool.close().await;
    rows
}

/// Makes the database answer every insert into `attempts` with what
/// `body` (PL/pgSQL) does, and runs a one-page batch through the worker
/// until its item is no longer `running`. Returns the item and the job as
/// they stand then.
async fn page_written_against(body: &str) -> (Value, Value) {
    let mut api = Api::start_with(2, 149, FAST, quick).await;
    pages(&api, "/cut", page("A page")).await;
    let token = api.key(&[Scope::Jobs]).await;
    let pool = api.lab.db.store.pool();
    sqlx::query("CREATE SEQUENCE refused_attempts")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE FUNCTION refuse_attempts() RETURNS trigger LANGUAGE plpgsql AS \
         $body$ BEGIN {body} RETURN NEW; END $body$"
    )))
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER refuse_attempts BEFORE INSERT ON attempts \
         FOR EACH ROW EXECUTE FUNCTION refuse_attempts()",
    )
    .execute(pool)
    .await
    .unwrap();
    let work = api.work();
    let reply = api
        .post(
            &token,
            "/v1/jobs",
            &json!({ "type": "batch", "urls": [Api::url("/cut/1")], "defaults": { "level": 1 } }),
        )
        .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    // The site is asked; what it answered meets the database's answer.
    let mut asked = 0;
    for _ in 0..100 {
        asked = api.lab.site.received_requests().await.unwrap().len();
        if asked > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(asked > 0, "the site was never asked");
    // Until the item ended or was put back to wait, for 15 s at most.
    let mut item = Value::Null;
    for _ in 0..150 {
        item = api.job_items(&token, &id).await[0].clone();
        if (item["state"] != "running" && item["state"] != "queued")
            || (item["state"] == "queued" && !item["not_before"].is_null())
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let job = api.get(&token, &format!("/v1/jobs/{id}")).await.json();
    work.stop().await;
    api.shut_down().await;
    (item, job)
}

/// QA round four lock-01: the connection to the database failed while
/// what a page came to was being written (a cut between the server and
/// Postgres; here the session that writes the attempt is ended under it,
/// once). That is never the page's failure: the item waits to be read
/// again, and its job does not end. Before, the item was written `failed`
/// with the error `internal`, and its job ended `failed`, though the site
/// had been asked for the page.
#[tokio::test]
async fn a_page_whose_attempt_met_a_lost_connection_waits_and_is_not_failed() {
    let (item, job) = page_written_against(
        "IF nextval('refused_attempts') = 1 THEN PERFORM pg_terminate_backend(pg_backend_pid()); END IF;",
    )
    .await;
    assert_eq!(item["state"], "queued", "{item:?}");
    assert!(!item["not_before"].is_null(), "{item:?}");
    assert_ne!(item["error"], "internal", "{item:?}");
    assert!(
        job["state"] == "running" || job["state"] == "paused",
        "{job:?}"
    );
    assert_eq!(job["items"]["failed"], 0, "{job:?}");
}

/// Review of #98: a statement the database refuses for what it is (here a
/// trigger's error, as a constraint or a value it cannot take would be)
/// fails the same way every time. It is the item's failure, not a wait:
/// deferred, it would come back every minute for ever and ask the site
/// again each time.
#[tokio::test]
async fn a_page_whose_attempt_the_database_refuses_fails() {
    let (item, job) =
        page_written_against("RAISE EXCEPTION 'the database refuses this attempt';").await;
    assert_eq!(item["state"], "failed", "{item:?}");
    assert_eq!(item["error"], "internal", "{item:?}");
    assert_eq!(job["items"]["failed"], 1, "{job:?}");
}

/// QA round four lock-01: a server that may have lost its database's lock
/// fences its store when it decides so. From that instant it writes
/// nothing: the page it was reading is cut and not written, its job is
/// neither ended nor given back (it is claimed again once its lease ran
/// out), and the job queued behind it is not claimed. Before, the server
/// went on writing until it exited, 8 to 60 s later: items `failed
/// internal`, jobs `failed`, and a claim, after another server had taken
/// the lock.
#[tokio::test]
async fn a_fenced_server_writes_nothing_more_and_claims_nothing() {
    let mut api = Api::start_with(2, 149, FAST, |config| {
        quick(config);
        config.jobs.max_running = 1;
    })
    .await;
    pages(
        &api,
        "/fenced",
        page("Slow").set_delay(Duration::from_secs(3)),
    )
    .await;
    let token = api.key(&[Scope::Jobs]).await;
    let work = api.work();
    for number in 1..=2 {
        let reply = api
            .post(
                &token,
                "/v1/jobs",
                &json!({
                    "type": "batch",
                    "urls": [Api::url(&format!("/fenced/{number}"))],
                    "defaults": { "level": 1 },
                }),
            )
            .await;
        assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    }
    // The first job's page is being read; the second waits behind it.
    for _ in 0..100 {
        if !api.lab.site.received_requests().await.unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let url = api.lab.db.url.clone();
    let before = job_rows(&url).await;
    assert!(
        before.iter().any(|row| row.contains(" running ")),
        "{before:?}"
    );

    let fenced = std::time::Instant::now();
    api.parts.store.fence();
    api.state.stop_at_once();
    work.stop().await;
    assert!(
        fenced.elapsed() < Duration::from_secs(3),
        "{:?}",
        fenced.elapsed()
    );
    // Past the moment the site answers the cut page, and past the job's
    // lease: nothing of this server's was written meanwhile.
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(job_rows(&url).await, before);
    assert_eq!(count_at(&url, "attempts").await, 0);
    api.shut_down().await;
}

/// How many rows `table` holds, asked over a pool of the test's own.
async fn count_at(url: &str, table: &str) -> i64 {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(url)
        .await
        .unwrap();
    let count = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
        .fetch_one(&pool)
        .await
        .unwrap();
    pool.close().await;
    count
}

#[tokio::test]
async fn a_job_waits_where_it_must_and_ends_when_it_may_wait_no_longer() {
    let mut api = Api::start_with(2, 149, FAST, quick).await;
    pages(&api, "/d", page("A page")).await;
    // Two pages a day.
    let (key, token) = api
        .key_with(
            &[Scope::Jobs, Scope::Sessions],
            KeyLimits {
                daily_page_budget: Some(2),
                ..common::ROOMY
            },
        )
        .await;
    let batch = json!({ "type": "batch", "urls": urls("/d", 3), "defaults": { "level": 1 } });
    common::clear_of_midnight().await;
    let reply = api.post(&token, "/v1/jobs", &batch).await;
    let id = reply.json()["id"].as_str().unwrap().to_owned();

    let work = api.work();
    // The third page is not failed for the budget: it waits for the day
    // to turn, and the job with it, in nobody's hands.
    let paused = api
        .job_until(&token, &id, |job| job["state"] == "paused")
        .await;
    assert_eq!(paused["paused"]["reason"], "budget_exhausted");
    let until: Timestamp = paused["paused"]["until"].as_str().unwrap().parse().unwrap();
    assert_eq!(
        until,
        kage_core::persona::place::next_local_midnight(Timestamp::now(), "UTC")
    );
    assert_eq!(
        paused["items"],
        json!({ "total": 3, "succeeded": 2, "failed": 0, "cancelled": 0, "pending": 1 })
    );
    let items = api.job_items(&token, &id).await;
    assert_eq!(items[2]["state"], "queued");
    assert_eq!(items[2]["request_id"], Value::Null);
    assert_eq!(asked(&api, "/d/").await, ["/d/1", "/d/2"]);

    // A job may wait only so long (`jobs.max_age`): past its deadline it
    // ends with what it has, and what is left says what it waited for.
    sqlx::query("UPDATE jobs SET deadline = now() - interval '1 second' WHERE id = $1::uuid")
        .bind(&id)
        .execute(api.lab.store().pool())
        .await
        .unwrap();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "partial", "{done}");
    assert_eq!(done["items"]["failed"], 1);
    let items = api.job_items(&token, &id).await;
    assert_eq!(items[2]["state"], "failed");
    assert_eq!(items[2]["error"], "expired: budget_exhausted");
    assert_eq!(asked(&api, "/d/").await.len(), 2);

    // A job whose key was disabled meanwhile fetches nothing. The worker
    // stops before the job is there: it would take it now and then, find
    // the day's budget spent and park it until midnight (F223).
    work.stop().await;
    let reply = api
        .post(
            &token,
            "/v1/jobs",
            &json!({ "type": "batch", "urls": urls("/d", 2), "defaults": { "level": 1 } }),
        )
        .await;
    assert_eq!(reply.status, StatusCode::CREATED);
    let orphan = reply.json()["id"].as_str().unwrap().to_owned();
    sqlx::query("UPDATE api_keys SET disabled_at = now() WHERE id = $1")
        .bind(key.as_uuid())
        .execute(api.lab.store().pool())
        .await
        .unwrap();
    let work = api.work();
    let mut state = String::new();
    for _ in 0..200 {
        state = sqlx::query_scalar("SELECT state FROM jobs WHERE id = $1::uuid")
            .bind(&orphan)
            .fetch_one(api.lab.store().pool())
            .await
            .unwrap();
        if state == "failed" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(state, "failed");
    let errors: Vec<Option<String>> =
        sqlx::query_scalar("SELECT error FROM job_items WHERE job_id = $1::uuid")
            .bind(&orphan)
            .fetch_all(api.lab.store().pool())
            .await
            .unwrap();
    assert_eq!(
        errors,
        [
            Some("key_disabled".to_owned()),
            Some("key_disabled".to_owned())
        ]
    );
    assert_eq!(asked(&api, "/d/").await.len(), 2);
    work.stop().await;
    api.shut_down().await;
}

/// F518: a server that lost a flow's job while the flow ran stores nothing of
/// what its steps captured: whoever holds the job ends it by the flow's result.
#[tokio::test]
async fn a_flow_that_another_server_took_over_leaves_no_captures() {
    let mut api = Api::start_with(2, 149, BROWSER_FAST, quick).await;
    let token = api.key(&[Scope::Jobs, Scope::Fetch]).await;
    let pool = api.lab.store().pool().clone();
    // Another claim takes the job as the flow's own result is written.
    for statement in [
        "CREATE FUNCTION take_over() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN
             UPDATE jobs SET worker = gen_random_uuid(),
                             lease_until = now() + interval '1 hour';
             RETURN NEW;
         END $$",
        "CREATE TRIGGER take_over AFTER INSERT ON results FOR EACH ROW
         EXECUTE FUNCTION take_over()",
    ] {
        sqlx::raw_sql(statement).execute(&pool).await.unwrap();
    }
    let flow = json!({
        "type": "flow", "level": 3,
        "actions": [
            { "action": "goto", "url": Api::url("/start") },
            { "action": "extract", "include": ["dom"] },
        ],
    });
    let created = api.post(&token, "/v1/jobs", &flow).await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
    let work = api.work();
    for _ in 0..400 {
        if count(&api, "results").await > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // Its runner ends before the server does.
    work.stop().await;
    assert_eq!(count(&api, "results").await, 1);
    assert_eq!(count(&api, "requests").await, 1);
    assert_eq!(count(&api, "job_items WHERE state = 'succeeded'").await, 0);
    api.shut_down().await;
}

/// F519: a key that is disabled while its job runs stops the job, as a cancel
/// does: the page under way is finished, and no other is asked for.
#[tokio::test]
async fn a_disabled_key_stops_its_running_job_as_a_cancel_does() {
    let mut api = Api::start_with(2, 149, FAST, quick).await;
    let work = api.work();
    let order = batch_of(&[Api::url("/held/1"), Api::url("/held/2")]);
    let (id, _, answer) = under_way(&api, &order).await;
    let pool = api.lab.store().pool().clone();
    let states = "SELECT state FROM job_items WHERE job_id = $1::uuid ORDER BY seq";

    sqlx::query("UPDATE api_keys SET disabled_at = now()")
        .execute(&pool)
        .await
        .unwrap();
    // The lease is renewed every second, and the page is held until this has
    // been seen.
    let mut now: Vec<String> = Vec::new();
    for _ in 0..400 {
        now = sqlx::query_scalar(states)
            .bind(&id)
            .fetch_all(&pool)
            .await
            .unwrap();
        if now[1] == "cancelled" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(now, ["running", "cancelled"]);
    answer.go();

    let auditor = api.key(&[Scope::Jobs, Scope::Admin]).await;
    let done = api.job_until(&auditor, &id, ended).await;
    assert_eq!(done["state"], "cancelled", "{done}");
    assert_eq!(done["error"], "key_disabled");
    assert_eq!(done["cancel_requested"], false);
    assert_eq!(done["items"]["succeeded"], 1);
    assert_eq!(asked(&api, "/held").await, ["/held/1"]);
    work.stop().await;
    api.shut_down().await;
}

/// Disables every key, and waits until the server that works the job has read
/// it: it looks at the key after each renewal of the lease, so that it has
/// looked twice when the third one is written.
async fn key_is_seen_disabled(api: &Api, job: &str) {
    let pool = api.lab.store().pool();
    sqlx::query("UPDATE api_keys SET disabled_at = now()")
        .execute(pool)
        .await
        .unwrap();
    let mut leases = BTreeSet::new();
    for _ in 0..600 {
        let until: Option<String> =
            sqlx::query_scalar("SELECT lease_until::text FROM jobs WHERE id = $1::uuid")
                .bind(job)
                .fetch_one(pool)
                .await
                .unwrap();
        leases.extend(until);
        // The one that was held, and three that were written since.
        if leases.len() >= 4 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the lease of {job} is not renewed");
}

/// F608: nothing of the job was left to be stopped: it ends as its page did,
/// and names no error.
#[tokio::test]
async fn a_job_whose_last_page_ends_after_its_key_was_disabled_has_succeeded() {
    let mut api = Api::start_with(2, 149, FAST, quick).await;
    let work = api.work();
    let order = batch_of(&[Api::url("/held/1")]);
    let (id, _, answer) = under_way(&api, &order).await;
    key_is_seen_disabled(&api, &id).await;
    answer.go();

    let auditor = api.key(&[Scope::Jobs, Scope::Admin]).await;
    let done = api.job_until(&auditor, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(done["error"], Value::Null, "{done}");
    work.stop().await;
    api.shut_down().await;
}

/// F608: a crawl that its key stops ends as a cancelled one, and says that it
/// could not go on, as one does that nobody worked (F502).
#[tokio::test]
async fn a_running_crawl_whose_key_is_disabled_says_that_it_failed() {
    let mut api = Api::start_with(2, 149, FAST, quick).await;
    let work = api.work();
    let seeds = [1, 2, 3].map(|number| Api::url(&format!("/held/{number}")));
    let order = json!({ "type": "crawl", "seeds": seeds, "max_depth": 0,
                        "defaults": { "level": 1 } });
    let (id, _, answer) = under_way(&api, &order).await;
    key_is_seen_disabled(&api, &id).await;
    answer.go();

    let auditor = api.key(&[Scope::Jobs, Scope::Admin]).await;
    let done = api.job_until(&auditor, &id, ended).await;
    assert_eq!(done["state"], "cancelled", "{done}");
    assert_eq!(done["error"], "key_disabled", "{done}");
    assert_eq!(done["crawl"]["ended"], "failed", "{done}");
    assert_eq!(asked(&api, "/held").await, ["/held/1"]);
    work.stop().await;
    api.shut_down().await;
}

/// F519: a job that nobody works, paused for a day or queued behind the limit,
/// ends as soon as its key is disabled, as after a cancel.
#[tokio::test]
async fn a_disabled_key_ends_its_waiting_jobs_at_once() {
    let mut api = Api::start_with(2, 149, FAST, |config| {
        quick(config);
        config.jobs.max_running = 1;
    })
    .await;
    let work = api.work();
    // The one place there is stays taken until the others have ended.
    let (held, token, answer) = page_under_way(&api).await;
    let (key, theirs) = api
        .key_with(&[Scope::Jobs, Scope::Fetch], common::ROOMY)
        .await;
    let mut waiting = Vec::new();
    for number in [2, 3] {
        let order = batch_of(&[Api::url(&format!("/held/{number}"))]);
        let reply = api.post(&theirs, "/v1/jobs", &order).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
        waiting.push(reply.json()["id"].as_str().unwrap().to_owned());
    }
    let pool = api.lab.store().pool().clone();
    sqlx::query(
        "UPDATE jobs SET state = 'paused', paused_reason = 'no_persona',
                paused_until = now() + interval '1 day'
         WHERE id = $1::uuid",
    )
    .bind(&waiting[0])
    .execute(&pool)
    .await
    .unwrap();

    sqlx::query("UPDATE api_keys SET disabled_at = now() WHERE id = $1")
        .bind(key.as_uuid())
        .execute(&pool)
        .await
        .unwrap();
    let auditor = api.key(&[Scope::Jobs, Scope::Admin]).await;
    for id in &waiting {
        let done = api.job_until(&auditor, id, ended).await;
        assert_eq!(done["state"], "failed", "{done}");
        assert_eq!(done["error"], "key_disabled");
    }
    read_once(&api, &token, &held, answer).await;
    work.stop().await;
    api.shut_down().await;
}

/// A job whose key was disabled cannot be ended, as the database is away: it is
/// given back, also where that has to wait for the database, and does not wait
/// for its lease as if it had lost its worker. The next claim ends it.
#[tokio::test]
async fn a_job_that_could_not_be_ended_is_given_back() {
    let mut api = Api::start_with(1, 149, FAST, quick).await;
    let (key, token) = api.key_with(&[Scope::Jobs], common::ROOMY).await;
    let auditor = api.key(&[Scope::Jobs, Scope::Admin]).await;
    let order = batch_of(&urls("/off", 1));
    let reply = api.post(&token, "/v1/jobs", &order).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    refuse(&api, "job_items", 1).await;
    let pool = api.lab.store().pool().clone();
    for statement in [
        "CREATE SEQUENCE refused_releases",
        "CREATE FUNCTION refuse_release() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN
             IF nextval('refused_releases') = 1 THEN
                 RAISE EXCEPTION 'refused' USING ERRCODE = '40001';
             END IF;
             RETURN NEW;
         END $$",
        "CREATE TRIGGER refuse_release BEFORE UPDATE ON jobs FOR EACH ROW
         WHEN (NEW.paused_reason = 'error') EXECUTE FUNCTION refuse_release()",
    ] {
        sqlx::query(statement).execute(&pool).await.unwrap();
    }
    sqlx::query("UPDATE api_keys SET disabled_at = now() WHERE id = $1")
        .bind(key.as_uuid())
        .execute(&pool)
        .await
        .unwrap();
    let work = api.work();
    let given_back = api.job_until(&auditor, &id, ended_or_given_back).await;
    assert_eq!(given_back["state"], "paused", "{given_back}");
    assert_eq!(lost_by(&api).await, 0);
    claimed_again(&api, &id).await;
    let done = api.job_until(&auditor, &id, ended).await;
    assert_eq!(done["error"], "key_disabled", "{done}");
    assert_eq!(asked(&api, "/off").await.len(), 0);
    work.stop().await;
    api.shut_down().await;
}

/// F520: a crawl whose frontier the database never takes is tried again every
/// half a minute, and a cancel ends it all the same.
#[tokio::test]
async fn a_cancel_ends_a_crawl_that_cannot_be_saved() {
    let mut api = Api::start_with(2, 149, FAST, quick).await;
    let linked = article("Linked").replace("</body>", "<a href=\"/c/2\">On</a></body>");
    assert!(linked.contains("/c/2"));
    let linked = ResponseTemplate::new(200).set_body_raw(linked, "text/html; charset=utf-8");
    pages(&api, "/c", linked).await;
    let pool = api.lab.store().pool().clone();
    for statement in [
        "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN RAISE EXCEPTION 'refused'; END $$",
        "CREATE TRIGGER refuse BEFORE INSERT ON crawl_frontier FOR EACH ROW
         WHEN (NEW.url LIKE '%/c/2') EXECUTE FUNCTION refuse()",
    ] {
        sqlx::raw_sql(statement).execute(&pool).await.unwrap();
    }
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let order = json!({ "type": "crawl", "seeds": [Api::url("/c/1")], "max_depth": 1,
                        "defaults": { "level": 1 } });
    let reply = api.post(&token, "/v1/jobs", &order).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();
    let given_back = |job: &Value| ended(job) || job["paused"]["reason"] == "error";
    let cut = api.job_until(&token, &id, given_back).await;
    assert_eq!(cut["state"], "paused", "{cut}");

    let cancel = format!("/v1/jobs/{id}/cancel");
    let cancelled = api.call(Method::POST, &cancel, Some(&token), None).await;
    assert_eq!(cancelled.status, StatusCode::OK);
    // Its half a minute is over with that, and it is not given back again.
    let again = |job: &Value| {
        let until = job["paused"]["until"].as_str();
        ended(job)
            || until.is_some_and(|until| until.parse::<Timestamp>().unwrap() > Timestamp::now())
    };
    let done = api.job_until(&token, &id, again).await;
    assert_eq!(done["state"], "cancelled", "{done}");
    assert_eq!(done["crawl"]["ended"], "cancelled");
    assert_eq!(done["items"]["pending"], 0);
    assert_eq!(asked(&api, "/c/").await, ["/c/1"]);
    work.stop().await;
    api.shut_down().await;
}

/// F514: a session's fetch that outlasted its wall time was read by any
/// persona once another worker took its job up, also after the session was
/// ended. The job is the session's as the fetch was.
#[tokio::test]
async fn a_carried_fetch_of_a_session_stays_the_sessions_after_a_restart() {
    let mut api = Api::start_with(4, 149, FAST, |config| {
        quick(config);
        config.scheduler.sync_wall_time = HumanDuration::new(Duration::from_millis(300));
    })
    .await;
    let token = api.key(&[Scope::Fetch, Scope::Jobs, Scope::Sessions]).await;
    let pool = api.lab.store().pool().clone();
    pages(&api, "/s", page("A page")).await;
    for id in ["kept", "over"] {
        let opened = api.post(&token, "/v1/sessions", &json!({ "id": id })).await;
        assert_eq!(opened.status, StatusCode::CREATED, "{:?}", opened.json());
    }
    let persona: uuid::Uuid =
        sqlx::query_scalar("SELECT persona_id FROM sessions WHERE id = 'kept'")
            .fetch_one(&pool)
            .await
            .unwrap();
    // Each session read a page a moment ago, so that its next one outlasts the
    // wall time in its persona's gap.
    let mut pacing = one_seat(20_000);
    pacing["custom"]["domain_concurrency"] = json!(4);
    let fetch = |id: &str, number: u32| {
        json!({ "url": Api::url(&format!("/s/{number}")), "level": 1,
                "session_id": id, "pacing": pacing })
    };
    let mut carried = Vec::new();
    for (id, number) in [("kept", 1), ("over", 2)] {
        let first = api.post(&token, "/v1/fetch", &fetch(id, number + 10)).await;
        if first.status == StatusCode::ACCEPTED {
            // The host was too slow for the wall time.
            let job = first.json()["job_id"].as_str().unwrap().to_owned();
            api.job_until(&token, &job, ended).await;
        } else {
            assert_eq!(first.status, StatusCode::OK, "{:?}", first.json());
        }
        let reply = api.post(&token, "/v1/fetch", &fetch(id, number)).await;
        assert_eq!(reply.status, StatusCode::ACCEPTED, "{:?}", reply.json());
        carried.push(reply.json()["job_id"].as_str().unwrap().to_owned());
    }
    // Then nobody is ready any more, and nobody knows until when: both jobs
    // wait in the store.
    sqlx::query("UPDATE personas SET state = 'cooling', cooling_reason = 'selftest_failed'")
        .execute(&pool)
        .await
        .unwrap();
    for job in &carried {
        let seen = api
            .job_until(&token, job, |job| ended(job) || job["state"] == "paused")
            .await;
        assert_eq!(seen["paused"]["reason"], "no_persona", "{seen}");
    }
    let over = api.delete(&token, "/v1/sessions/over").await;
    assert_eq!(over.status, StatusCode::NO_CONTENT);

    // Everybody is back, and what the jobs waited for is over.
    for change in [
        "UPDATE personas SET state = 'active', cooling_reason = NULL",
        "UPDATE job_items SET not_before = now() - interval '1 second' WHERE finished_at IS NULL",
        "UPDATE jobs SET paused_until = now() - interval '1 second' WHERE finished_at IS NULL",
    ] {
        sqlx::query(change).execute(&pool).await.unwrap();
    }
    let restarted = api.restarted_state();
    let work = Background::start(&restarted, Arc::new(DirectTransport::system()));
    let kept = api.job_until(&token, &carried[0], ended).await;
    let lost = api.job_until(&token, &carried[1], ended).await;

    assert_eq!(lost["state"], "failed", "{lost}");
    assert_eq!(kept["state"], "succeeded", "{kept}");
    assert_eq!(kept["session_id"], "kept");
    let items = api.job_items(&token, &carried[0]).await;
    let request = items[0]["request_id"].as_str().unwrap();
    let attempts = api
        .lab
        .store()
        .attempts()
        .list_for_request(request.parse().unwrap())
        .await
        .unwrap();
    assert_eq!(attempts.len(), 1, "{attempts:?}");
    assert_eq!(attempts[0].persona_id.unwrap().as_uuid(), persona);
    let items = api.job_items(&token, &carried[1]).await;
    assert_eq!(items[0]["error"], "session_not_found", "{items:?}");
    let read = asked(&api, "/s/").await;
    assert!(!read.contains(&"/s/2".to_owned()), "{read:?}");
    work.stop().await;
    api.shut_down().await;
}

#[tokio::test]
async fn a_job_in_a_session_is_read_by_the_sessions_persona() {
    let mut api = Api::start_with(3, 149, FAST, quick).await;
    pages(&api, "/s", page("A page")).await;
    let token = api.key(&[Scope::Jobs, Scope::Sessions, Scope::Fetch]).await;
    let batch = |session: &str| {
        json!({
            "type": "batch",
            "urls": urls("/s", 4),
            "defaults": { "level": 1 },
            "session_id": session,
        })
    };

    // A session that is not open is no session.
    api.post(&token, "/v1/jobs", &batch("proj-9"))
        .await
        .problem(StatusCode::NOT_FOUND, "session_not_found");
    // One whose persona an item cannot use is a conflict, and names the
    // item.
    let opened = api
        .post(&token, "/v1/sessions", &json!({ "id": "proj-9" }))
        .await;
    assert_eq!(opened.status, StatusCode::CREATED, "{:?}", opened.json());
    let mut picky = batch("proj-9");
    picky["items"] = json!([{ "url": Api::url("/s/9"), "persona": { "engines": ["firefox"] } }]);
    let conflict = api.post(&token, "/v1/jobs", &picky).await;
    let problem = conflict.problem(StatusCode::CONFLICT, "session_persona_conflict");
    assert_eq!(problem["item"], 4);
    assert_eq!(count(&api, "jobs").await, 0);

    let reply = api.post(&token, "/v1/jobs", &batch("proj-9")).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    assert_eq!(reply.json()["session_id"], "proj-9");
    let work = api.work();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");

    // Every page by the session's persona, in the session.
    let fetched = api
        .post(
            &token,
            "/v1/fetch",
            &json!({ "url": Api::url("/s/5"), "level": 1, "session_id": "proj-9" }),
        )
        .await
        .json();
    let own = personas_of(&api, &json!({ "request_id": fetched["id"] })).await;
    let items = api.job_items(&token, &id).await;
    for item in &items {
        assert_eq!(item["result"]["session_id"], "proj-9", "{item}");
        assert_eq!(personas_of(&api, item).await, own);
    }
    work.stop().await;
    api.shut_down().await;
}

/// F711: a session ends as its persona is retired. The page of a job that waits
/// for its turn then is told so, as those after it are, and so is a fetch that
/// is carried on as a job.
#[tokio::test]
async fn what_waits_in_a_session_is_told_that_its_persona_was_retired() {
    let mut api = Api::start_with(3, 149, BROWSER_FAST, |config| {
        quick(config);
        config.scheduler.sync_wall_time = HumanDuration::new(Duration::from_millis(1_500));
    })
    .await;
    pages(&api, "/s", page("A page")).await;
    let scopes = [Scope::Jobs, Scope::Sessions, Scope::Fetch, Scope::Admin];
    let token = api.key(&scopes).await;
    let work = api.work();
    let pacing = one_seat(4_000);
    let page = |number: u32| Api::url(&format!("/s/{number}"));
    for (kind, tail) in [("batch", 2), ("fetch", 1), ("flow", 2)] {
        let open = json!({ "id": kind });
        let opened = api.post(&token, "/v1/sessions", &open).await;
        assert_eq!(opened.status, StatusCode::CREATED, "{:?}", opened.json());
        let persona: uuid::Uuid =
            sqlx::query_scalar("SELECT persona_id FROM sessions WHERE id = $1")
                .bind(kind)
                .fetch_one(api.lab.store().pool())
                .await
                .unwrap();
        // The persona read a page a moment ago: the next waits for its gap.
        let fetch = |number| json!({ "url": page(number), "level": 1, "session_id": kind, "pacing": pacing });
        let first = api.post(&token, "/v1/fetch", &fetch(1)).await;
        assert_eq!(first.json()["outcome"], "ok", "{}", first.json());
        let made = match kind {
            "fetch" => api.post(&token, "/v1/fetch", &fetch(2)).await,
            "flow" => {
                let steps = json!([{ "action": "goto", "url": page(2) }]);
                let flow = json!({
                    "type": "flow", "level": 3, "actions": steps, "session_id": kind,
                    "pacing": pacing,
                });
                api.post(&token, "/v1/jobs", &flow).await
            }
            _ => {
                let batch = json!({
                    "type": "batch", "urls": [page(2), page(3)], "session_id": kind,
                    "defaults": { "level": 1, "pacing": pacing },
                });
                api.post(&token, "/v1/jobs", &batch).await
            }
        };
        let id = made.json()[if kind == "fetch" { "job_id" } else { "id" }]
            .as_str()
            .unwrap_or_else(|| panic!("{kind}: {}", made.json()))
            .to_owned();
        // Its request is there: it waits in the scheduler.
        for _ in 0..100 {
            if api.job_items(&token, &id).await[0]["request_id"].is_string() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let retire = format!("/v1/admin/personas/{persona}/retire");
        let retired = api.post(&token, &retire, &json!({})).await;
        assert_eq!(retired.status, StatusCode::OK, "{:?}", retired.json());

        let done = api.job_until(&token, &id, ended).await;
        assert_eq!(done["state"], "failed", "{kind}: {done}");
        let items = api.job_items(&token, &id).await;
        assert_eq!(items.len(), tail, "{kind}");
        let mut requests = 0;
        for item in &items {
            assert_eq!(item["error"], "session_not_found", "{kind}: {item}");
            assert_eq!(item["outcome"], Value::Null, "{kind}: {item}");
            if let Some(request) = item["request_id"].as_str() {
                let result = api.get(&token, &format!("/v1/results/{request}")).await;
                let result = result.json();
                assert_eq!(result["outcome"], "provider_error", "{kind}: {result}");
                assert_eq!(result["reason"], "session_not_found", "{kind}: {result}");
                assert_eq!(result["attempts"], json!([]), "{kind}: {result}");
                requests += 1;
            }
        }
        assert_eq!(
            requests, 1,
            "{kind}: one page had its turn to come: {items:?}"
        );
    }
    work.stop().await;
    let read = asked(&api, "/s/").await;
    assert!(read.iter().all(|path| path == "/s/1"), "{read:?}");
    assert_eq!(api.lab.chromium.with(|sidecar| sidecar.flows.len()), 0);
    api.shut_down().await;
}

/// F607: a session that is ended and opened again under its id is another one,
/// maybe another persona's. A job made in the first reads nothing in the second
/// and does not keep it in use.
#[tokio::test]
async fn a_job_does_not_go_on_in_a_session_opened_again_under_its_id() {
    let mut api = Api::start_with(2, 149, BROWSER_FAST, quick).await;
    pages(&api, "/s", page("A page")).await;
    let scopes = [Scope::Jobs, Scope::Sessions, Scope::Fetch, Scope::Crawl];
    let token = api.key(&scopes).await;
    let open = json!({ "id": "proj-9" });
    let opened = api.post(&token, "/v1/sessions", &open).await;
    assert_eq!(opened.status, StatusCode::CREATED, "{:?}", opened.json());
    let page = Api::url("/s/1");
    let mut jobs = Vec::new();
    for mut order in [
        json!({ "type": "batch", "urls": [&page], "defaults": { "level": 1 } }),
        json!({ "type": "crawl", "seeds": [&page], "defaults": { "level": 1 } }),
        json!({ "type": "flow", "level": 3, "actions": [{ "action": "goto", "url": &page }] }),
    ] {
        order["session_id"] = json!("proj-9");
        let reply = api.post(&token, "/v1/jobs", &order).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
        jobs.push(reply.json()["id"].as_str().unwrap().to_owned());
    }
    let session = "/v1/sessions/proj-9";
    let closed = api.call(Method::DELETE, session, Some(&token), None).await;
    assert!(closed.status.is_success(), "{:?}", closed.status);
    let opened = api.post(&token, "/v1/sessions", &open).await;
    assert_eq!(opened.status, StatusCode::CREATED, "{:?}", opened.json());

    let work = api.work();
    for id in &jobs {
        let done = api.job_until(&token, id, ended).await;
        assert_eq!(done["state"], "failed", "{done}");
        for item in api.job_items(&token, id).await {
            assert_eq!(item["error"], "session_not_found", "{done} {item}");
        }
    }
    work.stop().await;
    assert_eq!(asked(&api, "/s/").await.len(), 0);
    assert_eq!(api.lab.chromium.with(|sidecar| sidecar.flows.len()), 0);
    let unused: bool = sqlx::query_scalar("SELECT last_used_at = created_at FROM sessions")
        .fetch_one(api.lab.store().pool())
        .await
        .unwrap();
    assert!(unused, "a job of the first session used the second");
    api.shut_down().await;
}

#[tokio::test]
async fn an_admin_purges_a_keys_data_and_retention_deletes_what_is_old() {
    let mut api = Api::start_with(2, 149, FAST, quick).await;
    pages(&api, "/x", page("A page")).await;
    let admin = api.key(&[Scope::Admin]).await;
    let (mine, token) = api
        .key_with(&[Scope::Jobs, Scope::Fetch], common::ROOMY)
        .await;
    let (_, theirs) = api
        .key_with(&[Scope::Jobs, Scope::Fetch], common::ROOMY)
        .await;
    let fetch = |path: &str| json!({ "url": Api::url(path), "level": 1 });
    let batch = json!({ "type": "batch", "urls": urls("/x", 2), "defaults": { "level": 1 } });

    let work = api.work();
    let single = api.post(&token, "/v1/fetch", &fetch("/x/10")).await.json();
    let kept = api.post(&theirs, "/v1/fetch", &fetch("/x/11")).await.json();
    let job = api.post(&token, "/v1/jobs", &batch).await.json();
    let job = job["id"].as_str().unwrap().to_owned();
    api.job_until(&token, &job, ended).await;
    let other_job = api.post(&theirs, "/v1/jobs", &batch).await.json();
    let other_job = other_job["id"].as_str().unwrap().to_owned();
    api.job_until(&theirs, &other_job, ended).await;
    let item = api.job_items(&token, &job).await[0]["request_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(count(&api, "requests").await, 6);
    let artifacts = count(&api, "artifacts").await;
    assert!(artifacts >= 6, "{artifacts}");

    // Only an admin, only for a key there is, and never for the future.
    api.post(
        &token,
        "/v1/admin/purge",
        &json!({ "key_id": mine.to_string() }),
    )
    .await
    .problem(StatusCode::FORBIDDEN, "scope_missing");
    api.post(
        &admin,
        "/v1/admin/purge",
        &json!({ "key_id": uuid::Uuid::now_v7().to_string() }),
    )
    .await
    .problem(StatusCode::NOT_FOUND, "key_not_found");
    api.post(
        &admin,
        "/v1/admin/purge",
        &json!({ "key_id": mine.to_string(), "before": Timestamp::now() + jiff::SignedDuration::from_hours(1) }),
    )
    .await
    .problem(StatusCode::UNPROCESSABLE_ENTITY, "validation_failed");
    // QA round four, api-04: before the earliest the store can compare, a
    // day after Postgres's earliest moment (the purge also looks a day
    // before `before`), is the caller's value out of range, not a failure
    // inside Kage (`500`, "timestamp out of range" before); the earliest
    // itself is taken.
    for out_of_range in [
        "-004713-11-24T23:59:59Z",
        "-004713-11-24T00:00:00Z",
        "-009999-01-03T00:00:00Z",
    ] {
        let refused = api
            .post(
                &admin,
                "/v1/admin/purge",
                &json!({ "key_id": mine.to_string(), "before": out_of_range }),
            )
            .await
            .problem(StatusCode::UNPROCESSABLE_ENTITY, "validation_failed");
        assert_eq!(refused["field"], "before", "{refused}");
    }
    let earliest = api
        .post(
            &admin,
            "/v1/admin/purge",
            &json!({ "key_id": mine.to_string(), "before": "-004713-11-25T00:00:00Z" }),
        )
        .await;
    assert_eq!(earliest.status, StatusCode::OK, "{:?}", earliest.json());
    // Before anything of the key existed: nothing goes.
    let nothing = api
        .post(
            &admin,
            "/v1/admin/purge",
            &json!({ "key_id": mine.to_string(), "before": Timestamp::now() - jiff::SignedDuration::from_hours(1) }),
        )
        .await;
    assert_eq!(nothing.status, StatusCode::OK, "{:?}", nothing.json());
    assert_eq!(
        nothing.json(),
        json!({ "requests": 0, "jobs": 0, "artifacts": 0 })
    );

    let purged = api
        .post(
            &admin,
            "/v1/admin/purge",
            &json!({ "key_id": mine.to_string() }),
        )
        .await;

    assert_eq!(purged.status, StatusCode::OK, "{:?}", purged.json());
    let purged = purged.json();
    assert_eq!(purged["requests"], 3);
    assert_eq!(purged["jobs"], 1);
    assert!(purged["artifacts"].as_u64().unwrap() >= 3, "{purged}");
    // The key's results and its job are gone; the other key's are not.
    for gone in [single["id"].as_str().unwrap(), item.as_str()] {
        api.get(&token, &format!("/v1/results/{gone}"))
            .await
            .problem(StatusCode::NOT_FOUND, "result_not_found");
    }
    api.get(&token, &format!("/v1/jobs/{job}"))
        .await
        .problem(StatusCode::NOT_FOUND, "job_not_found");
    let theirs_result = api
        .get(
            &theirs,
            &format!("/v1/results/{}", kept["id"].as_str().unwrap()),
        )
        .await;
    assert_eq!(theirs_result.status, StatusCode::OK);
    assert_eq!(
        api.get(&theirs, &format!("/v1/jobs/{other_job}"))
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(count(&api, "requests").await, 3);
    assert_eq!(count(&api, "jobs").await, 1);
    // It is on the audit log, with what went.
    let audit = api.get(&admin, "/v1/admin/audit?limit=100").await;
    assert_eq!(audit.status, StatusCode::OK, "{:?}", audit.json());
    let events = audit.json();
    let events = events["events"].as_array().unwrap();
    let logged: Vec<&Value> = events
        .iter()
        .filter(|event| event["action"] == "admin.data.purge")
        .collect();
    // Every call is on the log, the refused ones too.
    assert!(logged.len() >= 4, "{events:?}");
    let done: Vec<&&Value> = logged
        .iter()
        .filter(|event| event["details"]["result"]["requests"] == 3)
        .collect();
    assert_eq!(done.len(), 1, "{logged:?}");
    assert_eq!(done[0]["target"], mine.to_string());
    assert_eq!(done[0]["outcome"], "success");
    assert_eq!(done[0]["details"]["result"]["jobs"], 1);

    // The retention sweep: finished jobs older than `jobs.retention_days`
    // go with everything of theirs, and results that are no job's when
    // they are as old as the artifacts may get.
    let soon = Timestamp::now() + jiff::SignedDuration::from_hours(24);
    assert_eq!(
        kage_api::jobs::sweep(&api.state, soon).await.unwrap(),
        (0, 0)
    );
    let later = Timestamp::now() + jiff::SignedDuration::from_hours(15 * 24);
    let (jobs, requests) = kage_api::jobs::sweep(&api.state, later).await.unwrap();
    assert_eq!((jobs, requests), (1, 3));
    assert_eq!(count(&api, "jobs").await, 0);
    assert_eq!(count(&api, "job_items").await, 0);
    assert_eq!(count(&api, "requests").await, 0);
    assert_eq!(count(&api, "artifacts").await, 0);
    work.stop().await;
    api.shut_down().await;
}

/// A pacing a request brings: one seat on the domain, a gap of `gap_ms`,
/// no break.
fn one_seat(gap_ms: u64) -> Value {
    json!({ "custom": {
        "gap_ms": { "dist": "uniform", "min": gap_ms, "max": gap_ms },
        "burst_pages": { "min": 50, "max": 50 },
        "burst_break_ms": { "dist": "uniform", "min": 0, "max": 0 },
        "daily_cap_per_persona_per_domain": 100_000,
        "domain_concurrency": 1,
        "domain_rpm": 1000,
    } })
}

/// QA round four's sched-03 (F240): under `domain_concurrency: 1` a page
/// whose retry may not have the site's one visitor (it tried the page and
/// failed) waits for that visit to end, ten minutes after its last page.
/// The batch's other pages do not wait with it: the visitor reads them at
/// once, and the job is `paused` `no_persona` only when nothing but the
/// retry is left. Before, the whole batch was `paused` `no_persona` for
/// the visit while its visitor was free.
#[tokio::test]
async fn a_retry_that_waits_for_the_visit_to_end_does_not_hold_the_batch() {
    let mut api = Api::start_with(2, 149, FAST, |config| {
        quick(config);
        config.scheduler.visit_idle = HumanDuration::new(Duration::from_mins(10));
    })
    .await;
    // The first page answers a server error once, then it is served.
    Mock::given(method("GET"))
        .and(path("/visit/1"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&api.lab.site)
        .await;
    pages(&api, "/visit", page("A page")).await;
    let token = api.key(&[Scope::Jobs]).await;
    let work = api.work();
    let batch = json!({
        "type": "batch",
        "urls": urls("/visit", 3),
        "defaults": { "level": 1, "max_retries": 1, "pacing": one_seat(200) },
    });
    let created = api.post(&token, "/v1/jobs", &batch).await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
    let job = created.json()["id"].as_str().unwrap().to_owned();

    // Only the retry waits: the job is given back once the other two
    // pages are read.
    let paused = api
        .job_until(&token, &job, |job| job["state"] == "paused")
        .await;
    assert_eq!(paused["paused"]["reason"], "no_persona", "{paused}");
    assert_eq!(paused["items"]["succeeded"], 2, "{paused}");
    let items = api.job_items(&token, &job).await;
    let states: Vec<&str> = items
        .iter()
        .map(|item| item["state"].as_str().unwrap())
        .collect();
    assert_eq!(states, ["queued", "succeeded", "succeeded"], "{items:?}");
    assert!(items[0]["not_before"].is_string(), "{items:?}");
    // The site's visitor read them: the persona the first page failed on.
    let visitor = personas_of(&api, &items[0]).await;
    assert_eq!(visitor.len(), 1, "{visitor:?}");
    assert_eq!(personas_of(&api, &items[1]).await, visitor);
    assert_eq!(personas_of(&api, &items[2]).await, visitor);
    assert_eq!(asked(&api, "/visit/1").await.len(), 1);

    api.call(
        Method::POST,
        &format!("/v1/jobs/{job}/cancel"),
        Some(&token),
        None,
    )
    .await;
    api.job_until(&token, &job, ended).await;
    work.stop().await;
    api.shut_down().await;
}

/// Review of #109 (F240): the retry that waits by itself for the end of
/// its visitor's visit asks again as soon as a page of the site says that
/// visit is over before its time. The visitor is turned away from the
/// second page (a block: it leaves the site and cools); the page goes to
/// another persona, and so does the retry, at once, instead of at the
/// time the visit would have ended. The job ends; before, it was
/// `paused` `no_persona` for ten minutes while the other persona was free.
#[tokio::test]
async fn a_retry_that_waits_by_itself_asks_again_when_its_visitor_leaves() {
    let mut api = Api::start_with(2, 149, FAST, |config| {
        quick(config);
        config.scheduler.visit_idle = HumanDuration::new(Duration::from_mins(10));
    })
    .await;
    Mock::given(method("GET"))
        .and(path("/visit/1"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&api.lab.site)
        .await;
    Mock::given(method("GET"))
        .and(path("/visit/2"))
        .respond_with(ResponseTemplate::new(403).set_body_raw(
            "<html><head><title>Attention Required! | Cloudflare</title></head>\
             <body><h1>Sorry, you have been blocked</h1>\
             <p>You are unable to access this site. Cloudflare Ray ID: 8f1</p></body></html>",
            "text/html; charset=utf-8",
        ))
        .up_to_n_times(1)
        .mount(&api.lab.site)
        .await;
    pages(&api, "/visit", page("A page")).await;
    let token = api.key(&[Scope::Jobs]).await;
    let work = api.work();
    let batch = json!({
        "type": "batch",
        "urls": urls("/visit", 3),
        "defaults": { "level": 1, "max_retries": 1, "pacing": one_seat(200) },
    });
    let created = api.post(&token, "/v1/jobs", &batch).await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
    let job = created.json()["id"].as_str().unwrap().to_owned();

    let done = api.job_until(&token, &job, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    let items = api.job_items(&token, &job).await;
    // The first page was tried by the visitor, and read by the other.
    let first = personas_of(&api, &items[0]).await;
    let second = personas_of(&api, &items[1]).await;
    assert_eq!(first.len(), 2, "{first:?}");
    assert_ne!(first[0], first[1]);
    assert_eq!(first, second);
    assert_eq!(asked(&api, "/visit/1").await.len(), 2);
    let ended_at: Timestamp = done["finished_at"].as_str().unwrap().parse().unwrap();
    let created_at: Timestamp = done["created_at"].as_str().unwrap().parse().unwrap();
    assert!(
        ended_at - created_at < jiff::SignedDuration::from_mins(2),
        "{done}"
    );
    work.stop().await;
    api.shut_down().await;
}

/// Review of #109 (F240): a block alone asks the waiting retry again. The
/// retry waits by itself for its visitor's visit to end; the visitor is
/// turned away from the next page, which has no retry: the page ends with
/// the visitor as its last reader, so only the block says that the visit
/// is over. The retry goes to the other persona at once.
#[tokio::test]
async fn a_block_of_its_visitor_asks_a_retry_that_waits_by_itself_again() {
    let mut api = Api::start_with(2, 149, FAST, |config| {
        quick(config);
        config.scheduler.visit_idle = HumanDuration::new(Duration::from_mins(10));
    })
    .await;
    Mock::given(method("GET"))
        .and(path("/visit/1"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&api.lab.site)
        .await;
    Mock::given(method("GET"))
        .and(path("/visit/2"))
        .respond_with(ResponseTemplate::new(403).set_body_raw(
            "<html><head><title>Attention Required! | Cloudflare</title></head>\
             <body><h1>Sorry, you have been blocked</h1>\
             <p>You are unable to access this site. Cloudflare Ray ID: 8f1</p></body></html>",
            "text/html; charset=utf-8",
        ))
        .mount(&api.lab.site)
        .await;
    pages(&api, "/visit", page("A page")).await;
    let token = api.key(&[Scope::Jobs]).await;
    let work = api.work();
    let batch = json!({
        "type": "batch",
        "items": [
            { "url": Api::url("/visit/1") },
            { "url": Api::url("/visit/2"), "max_retries": 0 },
        ],
        "defaults": { "level": 1, "max_retries": 1, "pacing": one_seat(200) },
    });
    let created = api.post(&token, "/v1/jobs", &batch).await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
    let job = created.json()["id"].as_str().unwrap().to_owned();

    let done = api.job_until(&token, &job, ended).await;
    let items = api.job_items(&token, &job).await;
    assert_eq!(items[0]["state"], "succeeded", "{done} {items:?}");
    assert_eq!(items[1]["state"], "failed", "{items:?}");
    let first = personas_of(&api, &items[0]).await;
    let second = personas_of(&api, &items[1]).await;
    // The blocked page's one attempt was the visitor's, as the first
    // page's first attempt; the retry was the other persona's.
    assert_eq!(second.len(), 1, "{second:?}");
    assert_eq!(first.len(), 2, "{first:?}");
    assert_eq!(first[0], second[0]);
    assert_ne!(first[1], second[0]);
    work.stop().await;
    api.shut_down().await;
}

/// F268: a failure at the visitor's proxy asks the waiting retry again, as
/// a block does: it ends that persona's visit. The next page, which has no
/// retry, fails at the proxy; the retry goes to the other persona at once
/// instead of ten minutes later.
#[tokio::test]
async fn a_proxy_failure_of_its_visitor_asks_a_retry_that_waits_by_itself_again() {
    let mut api = Api::start_with(2, 149, FAST, |config| {
        quick(config);
        config.scheduler.visit_idle = HumanDuration::new(Duration::from_mins(10));
    })
    .await;
    Mock::given(method("GET"))
        .and(path("/visit/1"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&api.lab.site)
        .await;
    pages(&api, "/visit", page("A page")).await;
    // The second page is a browser's, which says its proxy failed.
    api.lab.chromium.with(|sidecar| {
        sidecar.pages.insert(
            Api::url("/visit/2"),
            json!({
                "status": null,
                "error": {
                    "code": "proxy_failed",
                    "message": "net::ERR_PROXY_CONNECTION_FAILED",
                    "net_error": "ERR_PROXY_CONNECTION_FAILED",
                },
            }),
        );
    });
    let token = api.key(&[Scope::Jobs]).await;
    let work = api.work();
    let batch = json!({
        "type": "batch",
        "items": [
            { "url": Api::url("/visit/1") },
            { "url": Api::url("/visit/2"), "level": 3, "max_retries": 0 },
        ],
        "defaults": { "level": 1, "max_retries": 1, "pacing": one_seat(200) },
    });
    let created = api.post(&token, "/v1/jobs", &batch).await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
    let job = created.json()["id"].as_str().unwrap().to_owned();

    let done = api.job_until(&token, &job, ended).await;
    let items = api.job_items(&token, &job).await;
    assert_eq!(items[0]["state"], "succeeded", "{done} {items:?}");
    assert_eq!(items[1]["error"], "proxy_failed", "{items:?}");
    let first = personas_of(&api, &items[0]).await;
    let second = personas_of(&api, &items[1]).await;
    // The failure was the visitor's, as the first page's first attempt;
    // the retry was the other persona's.
    assert_eq!(second.len(), 1, "{second:?}");
    assert_eq!(first.len(), 2, "{first:?}");
    assert_eq!(first[0], second[0]);
    assert_ne!(first[1], second[0]);
    work.stop().await;
    api.shut_down().await;
}

/// F289 at the job: the site's one visitor is the scout of the site the
/// batch's first page redirects to, so that page stops there, and the other
/// persona has no seat while the visit goes on. The page waits by itself:
/// the visitor reads the site's other pages, and the site behind the
/// redirect is asked for nothing.
#[tokio::test]
async fn a_page_that_stopped_for_its_scout_does_not_hold_the_batch() {
    const OTHER: &str = "shop.other.test";
    let mut api = Api::start_with(2, 149, FAST, |config| {
        quick(config);
        config.scheduler.visit_idle = HumanDuration::new(Duration::from_mins(10));
    })
    .await;
    let other = MockServer::start().await;
    for proxy in &api.lab.proxies {
        proxy.route(&format!("{OTHER}:80"), *other.address());
    }
    Mock::given(method("GET"))
        .and(path("/visit/1"))
        .respond_with(
            ResponseTemplate::new(302).insert_header("location", format!("http://{OTHER}/open")),
        )
        .mount(&api.lab.site)
        .await;
    pages(&api, "/visit", page("A page")).await;
    let token = api.key(&[Scope::Jobs]).await;
    let work = api.work();
    let ask_for = async |urls: Vec<String>| -> String {
        let batch = json!({
            "type": "batch",
            "urls": urls,
            "defaults": { "level": 1, "max_retries": 1, "pacing": one_seat(200) },
        });
        let created = api.post(&token, "/v1/jobs", &batch).await;
        assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
        created.json()["id"].as_str().unwrap().to_owned()
    };
    // Whoever reads the first page is the site's visitor from then on.
    let warm = ask_for(vec![Api::url("/visit/0")]).await;
    api.job_until(&token, &warm, ended).await;
    let warm = api.job_items(&token, &warm).await;
    let visitor = personas_of(&api, &warm[0]).await.remove(0);
    api.lab
        .backend
        .set_scout(
            &kage_crawl::site::of_host(OTHER),
            visitor.parse().unwrap(),
            Timestamp::now(),
        )
        .await
        .unwrap();

    let job = ask_for(urls("/visit", 3)).await;
    let paused = api
        .job_until(&token, &job, |job| job["state"] == "paused")
        .await;
    assert_eq!(paused["paused"]["reason"], "no_persona", "{paused}");
    let items = api.job_items(&token, &job).await;
    let states: Vec<&str> = items
        .iter()
        .map(|item| item["state"].as_str().unwrap())
        .collect();
    assert_eq!(states, ["queued", "succeeded", "succeeded"], "{items:?}");
    let visitor = vec![visitor];
    assert_eq!(personas_of(&api, &items[0]).await, visitor);
    assert_eq!(personas_of(&api, &items[1]).await, visitor);
    // The page went to the persona once, and never beyond the redirect.
    assert_eq!(asked(&api, "/visit/1").await.len(), 1);
    assert_eq!(other.received_requests().await.unwrap().len(), 0);

    api.call(
        Method::POST,
        &format!("/v1/jobs/{job}/cancel"),
        Some(&token),
        None,
    )
    .await;
    api.job_until(&token, &job, ended).await;
    work.stop().await;
    api.shut_down().await;
}

/// A batch of three pages of one site and one visitor, given back with
/// two of them left, each for a reason of its own: the first page's retry
/// waits by itself for the visit's end, ten minutes ahead, and the third
/// page for the key's day, whose two pages are spent. Returns the API, its
/// worker, the key's token, the job and its midnight.
async fn two_waits() -> (Api, Background, String, String, Timestamp) {
    let api = Api::start_with(2, 149, FAST, |config| {
        quick(config);
        config.scheduler.visit_idle = HumanDuration::new(Duration::from_mins(10));
    })
    .await;
    Mock::given(method("GET"))
        .and(path("/visit/1"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&api.lab.site)
        .await;
    pages(&api, "/visit", page("A page")).await;
    let (_key, token) = api
        .key_with(
            &[Scope::Jobs],
            KeyLimits {
                daily_page_budget: Some(2),
                ..common::ROOMY
            },
        )
        .await;
    let work = api.work();
    let batch = json!({
        "type": "batch",
        "urls": urls("/visit", 3),
        "defaults": { "level": 1, "max_retries": 1, "pacing": one_seat(200) },
    });
    // The key's day is the one the job begins on.
    common::clear_of_midnight().await;
    let midnight = kage_core::persona::place::next_local_midnight(Timestamp::now(), "UTC");
    let created = api.post(&token, "/v1/jobs", &batch).await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
    let job = created.json()["id"].as_str().unwrap().to_owned();
    api.job_until(&token, &job, |job| job["state"] == "paused")
        .await;
    let items = api.job_items(&token, &job).await;
    let states: Vec<&str> = items
        .iter()
        .map(|item| item["state"].as_str().unwrap())
        .collect();
    assert_eq!(states, ["queued", "succeeded", "queued"], "{items:?}");
    (api, work, token, job, midnight)
}

/// When an item may be taken up again.
fn not_before(item: &Value) -> Timestamp {
    item["not_before"].as_str().unwrap().parse().unwrap()
}

/// How often each item of a job was sent, in the job's order.
async fn claims(api: &Api, job: &str) -> Vec<i32> {
    sqlx::query_scalar("SELECT claims FROM job_items WHERE job_id = $1::uuid ORDER BY seq")
        .bind(job)
        .fetch_all(api.lab.store().pool())
        .await
        .unwrap()
}

/// Review of #109 (F240) and F268: a job given back says the reason and
/// the time of the first of its waits. The retry was counted on the key's
/// day when its page was first sent: that the day is spent since does not
/// hold it, and the job comes back for it, not at midnight. (Before F268
/// the whole site waited for midnight, the retry with it.)
#[tokio::test]
async fn a_job_given_back_gives_the_reason_of_the_time_it_gives() {
    let (mut api, work, token, job, midnight) = two_waits().await;
    let paused = api.get(&token, &format!("/v1/jobs/{job}")).await.json();
    let until: Timestamp = paused["paused"]["until"].as_str().unwrap().parse().unwrap();
    let items = api.job_items(&token, &job).await;
    assert_eq!(not_before(&items[2]), midnight, "{items:?}");
    // In the day's last ten minutes the budget comes back first.
    let (first, reason) = if not_before(&items[0]) < midnight {
        (not_before(&items[0]), "no_persona")
    } else {
        (midnight, "budget_exhausted")
    };
    assert_eq!(until, first, "{paused}");
    assert_eq!(paused["paused"]["reason"], reason, "{paused}");

    api.call(
        Method::POST,
        &format!("/v1/jobs/{job}/cancel"),
        Some(&token),
        None,
    )
    .await;
    api.job_until(&token, &job, ended).await;
    work.stop().await;
    api.shut_down().await;
}

/// F268: once its time has come, the retry of a page that was counted is
/// sent while the key's day is spent, and the page that is not counted
/// yet is not. The other persona may still not have the site, so the
/// retry is told to wait again: that it was sent shows in its count.
#[tokio::test]
async fn a_counted_retry_goes_while_its_keys_day_is_spent() {
    let (mut api, work, token, job, _) = two_waits().await;
    let before = claims(&api, &job).await;
    sqlx::query(
        "UPDATE job_items SET not_before = now() - interval '1 second'
         WHERE job_id = $1::uuid AND seq = (SELECT min(seq) FROM job_items WHERE job_id = $1::uuid)",
    )
    .bind(&job)
    .execute(api.lab.store().pool())
    .await
    .unwrap();
    sqlx::query("UPDATE jobs SET paused_until = now() - interval '1 second' WHERE id = $1::uuid")
        .bind(&job)
        .execute(api.lab.store().pool())
        .await
        .unwrap();
    let mut sent = before.clone();
    for _ in 0..400 {
        sent = claims(&api, &job).await;
        if sent[0] > before[0] {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(sent, [before[0] + 1, before[1], before[2]]);

    api.call(
        Method::POST,
        &format!("/v1/jobs/{job}/cancel"),
        Some(&token),
        None,
    )
    .await;
    api.job_until(&token, &job, ended).await;
    work.stop().await;
    api.shut_down().await;
}

/// F268: at the job's deadline each item left says what it waited for
/// itself. Before, all of them said what one wait of the job was for.
#[tokio::test]
async fn items_left_at_the_deadline_say_each_what_it_waited_for() {
    let (mut api, work, token, job, _) = two_waits().await;
    sqlx::query(
        "UPDATE jobs SET deadline = now() - interval '1 second',
                         paused_until = now() - interval '1 second'
         WHERE id = $1::uuid",
    )
    .bind(&job)
    .execute(api.lab.store().pool())
    .await
    .unwrap();
    let done = api.job_until(&token, &job, ended).await;
    let items = api.job_items(&token, &job).await;
    assert_eq!(items[0]["error"], "expired: no_persona", "{done} {items:?}");
    assert_eq!(items[1]["state"], "succeeded", "{items:?}");
    assert_eq!(items[2]["error"], "expired: budget_exhausted", "{items:?}");
    work.stop().await;
    api.shut_down().await;
}

/// Writes down that an item of a job that nobody works waits for `reason`,
/// until `seconds` from now.
async fn put_off(api: &Api, job: &str, seq: i64, reason: &str, seconds: f64) {
    let done = sqlx::query(
        "UPDATE job_items SET waits_for = $3, not_before = now() + make_interval(secs => $4)
         WHERE job_id = $1::uuid AND seq = $2",
    )
    .bind(job)
    .bind(seq)
    .bind(reason)
    .bind(seconds)
    .execute(api.lab.store().pool())
    .await
    .unwrap();
    assert_eq!(done.rows_affected(), 1, "{job} {seq}");
}

/// The number of a job's last item.
async fn last_seq(api: &Api, job: &str) -> i64 {
    sqlx::query_scalar("SELECT max(seq) FROM job_items WHERE job_id = $1::uuid")
        .bind(job)
        .fetch_one(api.lab.store().pool())
        .await
        .unwrap()
}

/// Review of F268: an item that is in the scheduler again at its job's
/// deadline, its time having come, says what it was told before. Here the
/// site's one persona has read a page and does not read the next for a
/// minute. Nothing but the deadline wakes the job (F320).
#[tokio::test]
async fn an_item_in_the_scheduler_at_the_deadline_says_what_it_waited_for() {
    let mut api = Api::start_with(1, 149, FAST, quick).await;
    pages(&api, "/visit", page("A page")).await;
    let token = api.key(&[Scope::Jobs]).await;
    let work = api.work();
    let ask_for = async |urls: Value| -> String {
        let batch = json!({
            "type": "batch",
            "urls": urls,
            "defaults": { "level": 1, "pacing": one_seat(60_000) },
        });
        let created = api.post(&token, "/v1/jobs", &batch).await;
        assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
        created.json()["id"].as_str().unwrap().to_owned()
    };
    let first = ask_for(json!([Api::url("/visit/1")])).await;
    api.job_until(&token, &first, ended).await;
    work.stop().await;

    let job = ask_for(json!([Api::url("/visit/2")])).await;
    let last = last_seq(&api, &job).await;
    put_off(&api, &job, last, "no_persona", -1.0).await;
    due_in_five_seconds(&api, &job).await;
    let work = api.work();
    let done = api.job_until(&token, &job, ended).await;
    let items = api.job_items(&token, &job).await;
    assert_eq!(first_claims(&api, &job).await, 1, "{done}");
    assert_eq!(items[0]["error"], "expired: no_persona", "{done} {items:?}");
    assert_eq!(asked(&api, "/visit/2").await.len(), 0);
    work.stop().await;
    api.shut_down().await;
}

/// Has the job's deadline come in five seconds.
async fn due_in_five_seconds(api: &Api, job: &str) {
    sqlx::query("UPDATE jobs SET deadline = now() + interval '5 seconds' WHERE id = $1::uuid")
        .bind(job)
        .execute(api.lab.store().pool())
        .await
        .unwrap();
}

/// How often the first item of a job was given to the scheduler.
async fn first_claims(api: &Api, job: &str) -> i32 {
    sqlx::query_scalar("SELECT claims FROM job_items WHERE job_id = $1::uuid ORDER BY seq LIMIT 1")
        .bind(job)
        .fetch_one(api.lab.store().pool())
        .await
        .unwrap()
}

/// F397: a page is with the scheduler again at its job's deadline, and its
/// request cannot be ended now. The job is given back; at the next claim the
/// item says what it waited for all the same, in a flow as well.
#[tokio::test]
async fn an_item_whose_end_is_tried_again_says_what_it_waited_for() {
    let pacing = one_seat(60_000);
    let defaults = json!({ "level": 1, "pacing": pacing });
    for body in [
        json!({ "type": "batch", "urls": [Api::url("/visit/2")], "defaults": defaults }),
        json!({ "type": "crawl", "seeds": [Api::url("/visit/2")], "defaults": defaults }),
        json!({
            "type": "flow", "level": 3, "pacing": pacing,
            "actions": [{ "action": "goto", "url": Api::url("/visit/2") }],
        }),
    ] {
        let mut api = Api::start_with(1, 149, FAST, quick).await;
        let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
        let work = api.work();
        persona_has_read(&api, &token).await;
        let created = api.post(&token, "/v1/jobs", &body).await;
        assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
        let job = created.json()["id"].as_str().unwrap().to_owned();
        first_request(&api, &job).await;
        work.stop().await;
        for seq in 0..=last_seq(&api, &job).await {
            put_off(&api, &job, seq, "domain_paused", -1.0).await;
        }
        due_in_five_seconds(&api, &job).await;
        refuse_one(&api, "results", NOT_NOW).await;

        let work = api.work();
        let given_back = api.job_until(&token, &job, ended_or_given_back).await;
        assert_eq!(given_back["state"], "paused", "{given_back}");
        claimed_again(&api, &job).await;
        let done = api.job_until(&token, &job, ended).await;
        for item in api.job_items(&token, &job).await {
            assert_eq!(item["error"], "expired: domain_paused", "{done} {item}");
        }
        assert_eq!(asked(&api, "/visit/2").await.len(), 0);
        work.stop().await;
        api.shut_down().await;
    }
}

/// F549: a page whose time had come was with the scheduler again as its server
/// stopped, and the job's deadline came before another server took it up. The
/// item says what it had waited for all the same.
#[tokio::test]
async fn an_item_that_was_sent_again_before_a_stop_says_what_it_waited_for() {
    let pacing = one_seat(60_000);
    let defaults = json!({ "level": 1, "pacing": pacing });
    for body in [
        json!({ "type": "batch", "urls": [Api::url("/visit/2")], "defaults": defaults }),
        json!({ "type": "crawl", "seeds": [Api::url("/visit/2")], "defaults": defaults }),
        json!({
            "type": "flow", "level": 3, "pacing": pacing,
            "actions": [{ "action": "goto", "url": Api::url("/visit/2") }],
        }),
    ] {
        let mut api = Api::start_with(1, 149, FAST, quick).await;
        let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
        let work = api.work();
        persona_has_read(&api, &token).await;
        let created = api.post(&token, "/v1/jobs", &body).await;
        assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
        let job = created.json()["id"].as_str().unwrap().to_owned();
        first_request(&api, &job).await;
        work.stop().await;
        let last = last_seq(&api, &job).await;
        for seq in 0..=last {
            put_off(&api, &job, seq, "domain_paused", -1.0).await;
        }
        let sent = first_claims(&api, &job).await;

        // A server sends it again, and stops while it waits there.
        let work = api.work();
        for tries in 0.. {
            assert!(tries < 600, "{body}: it was not sent again");
            if first_claims(&api, &job).await > sent {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        work.stop().await;
        sqlx::query("UPDATE jobs SET deadline = now() WHERE id = $1::uuid")
            .bind(&job)
            .execute(api.lab.store().pool())
            .await
            .unwrap();

        let work = api.work();
        let done = api.job_until(&token, &job, ended).await;
        for item in api.job_items(&token, &job).await {
            assert_eq!(item["error"], "expired: domain_paused", "{done} {item}");
        }
        assert_eq!(asked(&api, "/visit/2").await.len(), 0);
        work.stop().await;
        api.shut_down().await;
    }
}

/// F397: a site was held at the job's deadline, and nobody claims the job
/// until that wait is over too. The items that waited with the site say so,
/// and one of a site whose wait was over before the deadline does not.
#[tokio::test]
async fn a_job_claimed_long_after_its_deadline_says_what_its_sites_waited_for() {
    let mut api = Api::start_with(1, 149, FAST, quick).await;
    let token = api.key(&[Scope::Jobs]).await;
    let batch = json!({
        "type": "batch",
        "urls": [Api::url("/visit/1"), Api::url("/visit/2"),
                 "http://shop.other.test/1", "http://shop.other.test/2"],
        "defaults": { "level": 1 },
    });
    let batch = api.post(&token, "/v1/jobs", &batch).await.json();
    let job = batch["id"].as_str().unwrap().to_owned();
    put_off(&api, &job, 0, "domain_paused", -30.0).await;
    put_off(&api, &job, 2, "domain_paused", -90.0).await;
    sqlx::query("UPDATE jobs SET deadline = now() - interval '1 minute' WHERE id = $1::uuid")
        .bind(&job)
        .execute(api.lab.store().pool())
        .await
        .unwrap();
    let work = api.work();
    let done = api.job_until(&token, &job, ended).await;
    let items = api.job_items(&token, &job).await;
    let said: Vec<&str> = items
        .iter()
        .filter_map(|item| item["error"].as_str())
        .collect();
    let paused = "expired: domain_paused";
    assert_eq!(said, [paused, paused, paused, "expired: waiting"], "{done}");
    work.stop().await;
    api.shut_down().await;
}

/// F397 for a crawl: its site was held at the deadline for one of two pages
/// that are to be sent again, and nobody claims it until that is over too.
/// The same when the second page cannot be ended with the first, whose hold is
/// not known any more at the next claim.
#[tokio::test]
async fn a_crawl_claimed_long_after_its_deadline_says_what_its_site_waited_for() {
    for refused in [false, true] {
        crawl_claimed_long_after_its_deadline(refused).await;
    }
}

/// Two pages of a crawl are with the scheduler as it is cancelled, and the item
/// of the first to come back cannot be written. The other one is ended all the
/// same, as in a batch (F391).
#[tokio::test]
async fn a_page_that_cannot_be_written_does_not_keep_a_crawl_from_ending_the_others() {
    let mut api = Api::start_with(1, 149, FAST, quick).await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let job = crawl_of_two_that_wait(&mut api, &token).await;
    refuse_first(&api, "job_items").await;
    left_by_its_server(&api, &job).await;
    let work = api.work();
    for tries in 0.. {
        assert!(tries < 600, "the pages were not sent again");
        let sent: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM job_items WHERE job_id = $1::uuid AND state = 'running'",
        )
        .bind(&job)
        .fetch_one(api.lab.store().pool())
        .await
        .unwrap();
        if sent == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let cancel = format!("/v1/jobs/{job}/cancel");
    let cancelled = api.post(&token, &cancel, &json!({})).await;
    assert_eq!(cancelled.status, StatusCode::OK, "{:?}", cancelled.json());
    let given_back = api.job_until(&token, &job, ended_or_given_back).await;
    assert_eq!(given_back["state"], "paused", "{given_back}");
    assert_eq!(given_back["items"]["cancelled"], 1, "{given_back}");
    claimed_again(&api, &job).await;
    let done = api.job_until(&token, &job, ended).await;
    let items = api.job_items(&token, &job).await;
    assert_eq!(items.len(), 2, "{items:?}");
    for item in &items {
        assert_eq!(item["error"], "cancelled", "{done} {item}");
    }
    work.stop().await;
    api.shut_down().await;
}

/// A crawl of two visitors, each with a page that waits for the one persona;
/// nobody works it any more.
async fn crawl_of_two_that_wait(api: &mut Api, token: &str) -> String {
    let work = api.work();
    persona_has_read(api, token).await;
    let mut pacing = one_seat(60_000);
    pacing["custom"]["domain_concurrency"] = json!(2);
    let crawl = json!({
        "type": "crawl", "seeds": [Api::url("/visit/2"), Api::url("/visit/3")], "visitors": 2,
        "defaults": { "level": 1, "pacing": pacing },
    });
    let created = api.post(token, "/v1/jobs", &crawl).await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
    let job = created.json()["id"].as_str().unwrap().to_owned();
    for tries in 0.. {
        assert!(tries < 600, "the pages were not begun");
        if requests_of(api, &job).await.len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    work.stop().await;
    job
}

async fn crawl_claimed_long_after_its_deadline(refused: bool) {
    let mut api = Api::start_with(1, 149, FAST, quick).await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let job = crawl_of_two_that_wait(&mut api, &token).await;
    put_off(&api, &job, 0, "domain_paused", -30.0).await;
    let pool = api.lab.store().pool();
    for change in [
        "UPDATE job_items SET waits_for = NULL, not_before = NULL
         WHERE job_id = $1::uuid AND seq = 1",
        "UPDATE jobs SET deadline = now() - interval '1 minute' WHERE id = $1::uuid",
    ] {
        sqlx::query(change).bind(&job).execute(pool).await.unwrap();
    }
    if refused {
        refuse_one(&api, "results", NOT_NOW).await;
        // Not the first one: the second.
        sqlx::query("ALTER SEQUENCE refused_results MINVALUE 0 RESTART 0")
            .execute(pool)
            .await
            .unwrap();
    }
    left_by_its_server(&api, &job).await;
    let work = api.work();
    if refused {
        let given_back = api.job_until(&token, &job, ended_or_given_back).await;
        assert_eq!(given_back["state"], "paused", "{given_back}");
        assert_eq!(given_back["items"]["failed"], 1, "{given_back}");
        claimed_again(&api, &job).await;
    }
    let done = api.job_until(&token, &job, ended).await;
    let items = api.job_items(&token, &job).await;
    assert_eq!(items.len(), 2, "{items:?}");
    for item in &items {
        assert_eq!(item["error"], "expired: domain_paused", "{done} {item}");
    }
    work.stop().await;
    api.shut_down().await;
}

/// F320 for a flow and a crawl: the deadline of a job whose one page waits
/// in the scheduler ends it, and nothing is asked of the site. The site's
/// one persona has read a page and does not read the next for a minute.
#[tokio::test]
async fn a_flow_and_a_crawl_that_wait_for_a_persona_end_at_their_deadline() {
    let mut api = Api::start_with(1, 149, FAST, quick).await;
    pages(&api, "/visit", page("A page")).await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let work = api.work();
    let ask_for = async |job: Value| -> String {
        let created = api.post(&token, "/v1/jobs", &job).await;
        assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
        created.json()["id"].as_str().unwrap().to_owned()
    };
    let pacing = one_seat(60_000);
    let first = ask_for(json!({
        "type": "batch",
        "urls": [Api::url("/visit/1")],
        "defaults": { "level": 1, "pacing": pacing },
    }))
    .await;
    api.job_until(&token, &first, ended).await;
    work.stop().await;

    let flow = json!({
        "type": "flow", "level": 3, "pacing": pacing,
        "actions": [{ "action": "goto", "url": Api::url("/visit/2") }],
    });
    let crawl = json!({
        "type": "crawl", "seeds": [Api::url("/visit/3")],
        "defaults": { "level": 1, "pacing": pacing },
    });
    let mut jobs = Vec::new();
    for job in [flow, crawl] {
        let job = ask_for(job).await;
        due_in_five_seconds(&api, &job).await;
        jobs.push(job);
    }
    let work = api.work();
    for job in &jobs {
        let done = api.job_until(&token, job, ended).await;
        // It waited in the scheduler when its deadline came.
        assert_eq!(first_claims(&api, job).await, 1, "{done}");
        for item in api.job_items(&token, job).await {
            assert_eq!(item["error"], "expired: waiting", "{done} {item}");
        }
    }
    for page in ["/visit/2", "/visit/3"] {
        assert_eq!(asked(&api, page).await.len(), 0, "{page}");
    }
    let flows = api.lab.chromium.with(|sidecar| sidecar.flows.len());
    assert_eq!(flows, 0);
    work.stop().await;
    api.shut_down().await;
}

/// F321: a job past its deadline that nobody works ends at once, whatever
/// the running jobs do: one that is queued behind `jobs.max_running`, and
/// one that is paused. Nothing is asked of the site for it. The one place is
/// held by a batch whose second page waits two minutes for the visitor.
#[tokio::test]
async fn a_job_nobody_works_ends_at_its_deadline_behind_the_limit() {
    let mut api = Api::start_with(1, 149, FAST, |config| {
        quick(config);
        config.jobs.max_running = 1;
    })
    .await;
    pages(&api, "/held", page("Held")).await;
    pages(&api, "/late", page("Late")).await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let ask_for = async |job: Value| -> String {
        let created = api.post(&token, "/v1/jobs", &job).await;
        assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
        created.json()["id"].as_str().unwrap().to_owned()
    };
    let work = api.work();
    let holder = ask_for(json!({
        "type": "batch", "urls": urls("/held", 2),
        "defaults": { "level": 1, "pacing": one_seat(120_000) },
    }))
    .await;
    api.job_until(&token, &holder, |job| job["items"]["succeeded"] == 1)
        .await;

    let queued = ask_for(json!({
        "type": "batch", "urls": urls("/late", 2), "defaults": { "level": 1 },
    }))
    .await;
    let flow = ask_for(json!({
        "type": "flow", "level": 3,
        "actions": [{ "action": "goto", "url": Api::url("/late/3") }],
    }))
    .await;
    let crawl = ask_for(json!({
        "type": "crawl", "seeds": [Api::url("/late/4")], "defaults": { "level": 1 },
    }))
    .await;
    let paused = ask_for(json!({
        "type": "batch", "urls": [Api::url("/late/5")], "defaults": { "level": 1 },
    }))
    .await;
    sqlx::query(
        "UPDATE jobs SET state = 'paused', paused_reason = 'no_persona',
                paused_until = now() + interval '1 hour' WHERE id = $1::uuid",
    )
    .bind(&paused)
    .execute(api.lab.store().pool())
    .await
    .unwrap();
    // One whose deadline is not over stays where it is.
    let early = ask_for(json!({
        "type": "batch", "urls": [Api::url("/late/6")], "defaults": { "level": 1 },
    }))
    .await;
    let late = [queued, flow, crawl, paused];
    for job in &late {
        sqlx::query("UPDATE jobs SET deadline = now() - interval '1 second' WHERE id = $1::uuid")
            .bind(job)
            .execute(api.lab.store().pool())
            .await
            .unwrap();
    }
    for job in &late {
        let done = api.job_until(&token, job, ended).await;
        assert_eq!(done["items"]["pending"], 0, "{done}");
        assert_eq!(done["items"]["succeeded"], 0, "{done}");
        assert_eq!(done["state"], "failed", "{done}");
        for item in api.job_items(&token, job).await {
            assert_eq!(item["error"], "expired: waiting", "{done} {item}");
        }
    }
    let running = api.get(&token, &format!("/v1/jobs/{holder}")).await.json();
    assert_eq!(running["state"], "running", "{running}");
    let early = api.get(&token, &format!("/v1/jobs/{early}")).await.json();
    assert_eq!(early["state"], "queued", "{early}");
    assert_eq!(asked(&api, "/late/").await, Vec::<String>::new());
    let flows = api.lab.chromium.with(|sidecar| sidecar.flows.len());
    assert_eq!(flows, 0);
    work.stop().await;
    api.shut_down().await;
}

/// F322: a fetch carried on as a job ends at the job's deadline when it
/// waits for its persona then, and its request with it. One whose page is
/// being read then is finished.
#[tokio::test]
async fn a_carried_fetch_ends_at_its_jobs_deadline_unless_its_page_is_being_read() {
    let mut api = Api::start_with(1, 149, FAST, |config| {
        quick(config);
        config.scheduler.sync_wall_time = HumanDuration::new(Duration::from_millis(300));
        // Less than a configuration may say: the test does not wait a minute.
        config.jobs.max_age = HumanDuration::new(Duration::from_secs(4));
    })
    .await;
    pages(
        &api,
        "/slow",
        page("Slow").set_delay(Duration::from_secs(10)),
    )
    .await;
    pages(&api, "/wait", page("Waited")).await;
    let token = api.key(&[Scope::Fetch, Scope::Jobs]).await;
    let work = api.work();
    let carried = async |path: &str| -> (String, String) {
        let fetch = json!({
            "url": Api::url(path), "level": 1, "max_retries": 0, "pacing": one_seat(120_000),
        });
        let reply = api.post(&token, "/v1/fetch", &fetch).await;
        assert_eq!(reply.status, StatusCode::ACCEPTED, "{:?}", reply.json());
        let of = |name: &str| reply.json()[name].as_str().unwrap().to_owned();
        (of("id"), of("job_id"))
    };
    // Its page takes ten seconds, and its job's deadline comes after four.
    let (_, job) = carried("/slow/1").await;
    let done = api.job_until(&token, &job, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    let moment = |name: &str| -> Timestamp { done[name].as_str().unwrap().parse().unwrap() };
    assert!(moment("deadline") < moment("finished_at"), "{done}");
    assert_eq!(asked(&api, "/slow/").await.len(), 1);

    // The one persona reads its next page in two minutes.
    let (request, job) = carried("/wait/1").await;
    let done = api.job_until(&token, &job, ended).await;
    assert_eq!(done["state"], "failed", "{done}");
    let items = api.job_items(&token, &job).await;
    assert_eq!(items[0]["error"], "expired: waiting", "{items:?}");
    let result = api.get(&token, &format!("/v1/results/{request}")).await;
    assert_eq!(result.status, StatusCode::OK, "{:?}", result.json());
    assert_eq!(result.json()["outcome"], "provider_error");
    assert_eq!(result.json()["reason"], "expired: waiting");
    assert_eq!(asked(&api, "/wait/").await.len(), 0);
    work.stop().await;
    api.shut_down().await;
}

/// F362: a flow that is told to wait an hour, and whose worker then failed
/// inside, is given back for the hour with what it waits for, not with the
/// failure: a cancel ends it at once, as any job that waits.
#[tokio::test]
async fn a_flow_that_waits_after_a_failed_run_is_cancelled_at_once() {
    let mut api = Api::start_with(1, 149, FAST, quick).await;
    let token = api.key(&[Scope::Jobs]).await;
    let flow = json!({
        "type": "flow", "level": 3,
        "actions": [{ "action": "goto", "url": Api::url("/visit/1") }],
    });
    let created = api.post(&token, "/v1/jobs", &flow).await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
    let job = created.json()["id"].as_str().unwrap().to_owned();
    for change in [
        "UPDATE job_items SET waits_for = 'no_persona', not_before = now() + interval '1 hour'
         WHERE job_id = $1::uuid",
        "UPDATE jobs SET state = 'paused', paused_reason = 'error',
                paused_until = now() - interval '1 second' WHERE id = $1::uuid",
    ] {
        let changed = sqlx::query(change).bind(&job);
        changed.execute(api.lab.store().pool()).await.unwrap();
    }
    let work = api.work();
    let waits = |job: &Value| {
        let until = job["paused"]["until"].as_str().unwrap_or_default();
        until
            .parse::<Timestamp>()
            .is_ok_and(|until| until > Timestamp::now())
    };
    let paused = api.job_until(&token, &job, waits).await;
    assert_eq!(paused["paused"]["reason"], "no_persona", "{paused}");
    let cancel = format!("/v1/jobs/{job}/cancel");
    let cancelled = api.post(&token, &cancel, &json!({})).await;
    assert!(cancelled.status.is_success(), "{:?}", cancelled.json());
    let done = api.job_until(&token, &job, ended).await;
    assert_eq!(done["state"], "cancelled", "{done}");
    work.stop().await;
    api.shut_down().await;
}

/// A job as a server leaves it that went away while it worked it: its lease
/// has run out.
async fn left_by_its_server(api: &Api, job: &str) {
    let left = sqlx::query(
        "UPDATE jobs SET state = 'running', worker = gen_random_uuid(),
                lease_until = now() - interval '1 second',
                paused_until = NULL, paused_reason = NULL
         WHERE id = $1::uuid AND finished_at IS NULL",
    )
    .bind(job)
    .execute(api.lab.store().pool())
    .await
    .unwrap();
    assert_eq!(left.rows_affected(), 1);
}

/// F374: a flow that ran, and whose server went away while the ends of its
/// steps were written, is not run again: the next claim ends its items by
/// the flow's stored result.
#[tokio::test]
async fn a_flow_whose_steps_were_half_written_is_not_run_again() {
    let mut api = Api::start_with(2, 149, BROWSER_FAST, quick).await;
    let token = api.key(&[Scope::Jobs, Scope::Fetch]).await;
    let pool = api.lab.store().pool().clone();
    for statement in [
        "CREATE FUNCTION refuse_step() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN RAISE EXCEPTION 'refused'; END $$",
        "CREATE TRIGGER refuse_step BEFORE UPDATE ON job_items FOR EACH ROW
         WHEN (NEW.seq = 1 AND NEW.finished_at IS NOT NULL)
         EXECUTE FUNCTION refuse_step()",
    ] {
        sqlx::query(statement).execute(&pool).await.unwrap();
    }
    let flow = json!({
        "type": "flow", "level": 3,
        "actions": [
            { "action": "goto", "url": Api::url("/start") },
            { "action": "type", "selector": "input[name=q]", "text": "lamp" },
            { "action": "press", "key": "Enter" },
        ],
    });
    let created = api.post(&token, "/v1/jobs", &flow).await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
    let job = created.json()["id"].as_str().unwrap().to_owned();
    let flows = |api: &Api| api.lab.chromium.with(|sidecar| sidecar.flows.len());

    // The flow runs, and its second step's end cannot be written.
    let work = api.work();
    let failed = |job: &Value| job["paused"]["reason"] == "error";
    api.job_until(&token, &job, failed).await;
    work.stop().await;
    assert_eq!(flows(&api), 1);

    // The next server takes the job up.
    sqlx::query("DROP TRIGGER refuse_step ON job_items")
        .execute(&pool)
        .await
        .unwrap();
    left_by_its_server(&api, &job).await;
    let work = api.work();
    let done = api.job_until(&token, &job, ended).await;
    assert_eq!(flows(&api), 1, "{done}");
    assert_eq!(done["state"], "partial", "{done}");
    let items = api.job_items(&token, &job).await;
    assert_eq!(items.len(), 4);
    for step in &items[..3] {
        assert_eq!(step["error"], "interrupted", "{step}");
    }
    assert_eq!(items[3]["state"], "succeeded", "{}", items[3]);
    let request = items[3]["request_id"].as_str().unwrap();
    let result = api.get(&token, &format!("/v1/results/{request}")).await;
    assert_eq!(result.status, StatusCode::OK, "{:?}", result.json());
    assert_eq!(result.json()["outcome"], "ok");
    let written: i64 = sqlx::query_scalar("SELECT count(*) FROM requests WHERE job_id = $1::uuid")
        .bind(&job)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(written, 1);
    work.stop().await;
    api.shut_down().await;
}

/// A flow that types and sends a form.
fn ordering() -> Value {
    json!({
        "type": "flow", "level": 3,
        "actions": [
            { "action": "goto", "url": Api::url("/start") },
            { "action": "type", "selector": "input[name=q]", "text": "lamp" },
            { "action": "press", "key": "Enter" },
        ],
    })
}

/// A job of `ordering` whose flow began and acted at the moments given, and
/// whose server went away then. Its row is changed as `change` says.
async fn acted_and_left(
    api: &Api,
    (key, token): (ApiKeyId, &str),
    (began, acted): (Timestamp, Timestamp),
    change: &str,
) -> (String, RequestId) {
    let created = api.post(token, "/v1/jobs", &ordering()).await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
    let job = created.json()["id"].as_str().unwrap().to_owned();
    let request = RequestId::new();
    let store = api.lab.store();
    let record = RequestRecord {
        id: request,
        api_key_id: Some(key),
        job_id: Some(job.parse().unwrap()),
        session_id: None,
        url: Api::url("/start"),
        method: "GET".to_owned(),
        domain: SITE.to_owned(),
        level: Level::Human,
        spec: ordering(),
        created_at: began,
        finished_at: None,
        outcome: None,
    };
    store.requests().insert(&record).await.unwrap();
    for change in [
        format!("UPDATE requests SET acted_at = '{acted}' WHERE job_id = $1::uuid AND id = $2"),
        "UPDATE job_items SET request_id = $2 WHERE job_id = $1::uuid AND seq = 0".to_owned(),
        format!("UPDATE jobs SET {change} WHERE id = $1::uuid AND $2::uuid IS NOT NULL"),
    ] {
        let changed = sqlx::query(sqlx::AssertSqlSafe(change))
            .bind(&job)
            .bind(request.as_uuid())
            .execute(store.pool())
            .await
            .unwrap();
        assert_eq!(changed.rows_affected(), 1);
    }
    left_by_its_server(api, &job).await;
    (job, request)
}

/// F388: a server went away while a flow ran that had typed, and wrote down
/// no more than that. The next claim does not run it again, and says so to
/// its caller, also past the job's deadline; a cancel stays a cancel.
#[tokio::test]
async fn a_flow_that_acted_as_its_server_went_away_is_not_run_again() {
    let mut api = Api::start_with(1, 149, BROWSER_FAST, quick).await;
    let (key, token) = api
        .key_with(&[Scope::Jobs, Scope::Fetch], common::ROOMY)
        .await;
    let mut jobs = Vec::new();
    for (change, state, said) in [
        ("cancel_requested = false", "failed", "flow_acted"),
        ("deadline = now()", "failed", "flow_acted"),
        ("cancel_requested = true", "cancelled", "cancelled"),
    ] {
        let now = Timestamp::now();
        let (job, request) = acted_and_left(&api, (key, &token), (now, now), change).await;
        jobs.push((job, request.to_string(), state, said));
    }
    let work = api.work();
    for (job, request, state, said) in jobs {
        let done = api.job_until(&token, &job, ended).await;
        assert_eq!(done["state"], state, "{done}");
        let items = api.job_items(&token, &job).await;
        assert_eq!(items[3]["error"], said, "{items:?}");
        assert_eq!(items[3]["request_id"], request.as_str(), "{items:?}");
        assert_eq!(reason_of(&api, &request).await.as_deref(), Some(said));
    }
    let flows = api.lab.chromium.with(|sidecar| sidecar.flows.len());
    assert_eq!(flows, 0);
    work.stop().await;
    api.shut_down().await;
}

/// Such a flow whose attempt was stored, though not its result, ends with what
/// stopped the attempt, also where the job's deadline ends it before anything
/// is run; one whose attempt was the last anyway says why that ended.
#[tokio::test]
async fn a_flow_that_acted_keeps_what_stopped_its_attempt() {
    let mut api = Api::start_with(1, 149, BROWSER_FAST, quick).await;
    let (key, token) = api
        .key_with(&[Scope::Jobs, Scope::Fetch], common::ROOMY)
        .await;
    let persona = api.lab.personas[0].id;
    let began = Timestamp::now() - jiff::SignedDuration::from_secs(20);
    let acted = began + jiff::SignedDuration::from_secs(5);
    let mut jobs = Vec::new();
    for (outcome, own) in [
        (Outcome::Captcha, None),
        (Outcome::Timeout, Some("step_timeout")),
    ] {
        let left = acted_and_left(&api, (key, &token), (began, acted), "deadline = now()");
        let (job, request) = left.await;
        let attempt = Attempt {
            outcome,
            reason: own.map(str::to_owned),
            is_final: own.is_some(),
            ..flow_attempt(request, persona, began, Api::url("/start"))
        };
        api.lab.store().attempts().insert(&attempt).await.unwrap();
        jobs.push((job, request, outcome, own.unwrap_or("flow_acted")));
    }
    let work = api.work();
    for (job, request, outcome, said) in jobs {
        let done = api.job_until(&token, &job, ended).await;
        assert_eq!(done["state"], "failed", "{done}");
        let items = api.job_items(&token, &job).await;
        assert_eq!(items[3]["outcome"], outcome.as_str(), "{items:?}");
        assert_eq!(items[3]["error"], said, "{items:?}");
        let result = api.get(&token, &format!("/v1/results/{request}")).await;
        assert_eq!(result.json()["outcome"], outcome.as_str());
        assert_eq!(result.json()["reason"], said);
    }
    let flows = api.lab.chromium.with(|sidecar| sidecar.flows.len());
    assert_eq!(flows, 0);
    work.stop().await;
    api.shut_down().await;
}

/// F388: a flow of a job acts only while the job is held by whoever runs it.
/// One whose job is taken over while it is under way is not let, and is not
/// marked. A worker that does not hold the job as it begins asks no browser
/// for anything (F497).
#[tokio::test]
async fn a_flow_acts_only_while_its_job_is_held() {
    let mut api = Api::start_with(1, 149, BROWSER_FAST, quick).await;
    let token = api.key(&[Scope::Jobs]).await;
    let created = api.post(&token, "/v1/jobs", &ordering()).await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
    let job: JobId = created.json()["id"].as_str().unwrap().parse().unwrap();
    let [stranger, first, next] = [(); 3].map(|()| uuid::Uuid::now_v7());
    let store = api.lab.store();
    let hold = |worker: uuid::Uuid| {
        sqlx::query(
            "UPDATE jobs SET state = 'running', worker = $2, started_at = now(),
                    lease_until = now() + interval '1 hour' WHERE id = $1",
        )
        .bind(job.as_uuid())
        .bind(worker)
        .execute(store.pool())
    };
    let run = |worker: uuid::Uuid| {
        let actions = serde_json::from_value(ordering()["actions"].clone()).unwrap();
        api.lab.pipeline.fetch(FetchOrder {
            job: Some(job),
            lease: Some(Lease::new(job, worker)),
            flow: Some(FlowPlan {
                actions,
                typos: false,
            }),
            ..FetchOrder::get(Api::url("/start").parse().unwrap(), Priority::Job)
        })
    };
    hold(first).await.unwrap();
    let lost = run(stranger).await.unwrap_err();
    assert!(lost.is_lease_lost(), "{lost}");
    assert_eq!(api.lab.chromium.with(|sidecar| sidecar.flows.len()), 0);

    // The next worker takes the job while the first one's flow is under way.
    let (wait, mut answer) = hold_back();
    api.lab
        .chromium
        .with(|sidecar| sidecar.on_flow = Some(OnFlow(Box::new(wait))));
    let (cut, ()) = tokio::join!(run(first), async {
        answer.asked().await;
        hold(next).await.unwrap();
        answer.go();
    });
    let let_act = || api.lab.chromium.with(|sidecar| sidecar.permitted.len());
    assert_eq!(let_act(), 0);
    let kept = run(next).await;
    assert_eq!(let_act(), 1);
    for (report, acts) in [(cut.unwrap(), false), (kept.unwrap(), true)] {
        let marked = store.requests().acted_at(report.request).await;
        assert_eq!(marked.unwrap().is_some(), acts);
        assert_eq!(report.last.unwrap().acted, acts);
    }
    api.shut_down().await;
}

/// The job of a flow is another worker's from right after its runner was told
/// that it still holds it: what the flow captured is not stored either.
#[tokio::test]
async fn the_captures_of_a_flow_are_stored_only_while_its_job_is_held() {
    let mut api = Api::start_with(1, 149, BROWSER_FAST, |config| {
        quick(config);
        // No renewal but the one that asks once the flow is over.
        config.jobs.lease = HumanDuration::from_mins(5);
    })
    .await;
    let pool = api.lab.store().pool().clone();
    for statement in [
        "CREATE FUNCTION taken() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN
             IF EXISTS (SELECT 1 FROM results JOIN requests ON requests.id = request_id
                        WHERE requests.job_id = NEW.id) THEN
                 UPDATE jobs SET worker = gen_random_uuid(), error = 'taken'
                 WHERE id = NEW.id;
             END IF;
             RETURN NULL;
         END $$",
        "CREATE TRIGGER taken AFTER UPDATE ON jobs FOR EACH ROW
         WHEN (OLD.worker = NEW.worker AND OLD.lease_until < NEW.lease_until)
         EXECUTE FUNCTION taken()",
    ] {
        sqlx::query(statement).execute(&pool).await.unwrap();
    }
    let token = api.key(&[Scope::Jobs]).await;
    let flow = json!({
        "type": "flow", "level": 3,
        "actions": [
            { "action": "goto", "url": Api::url("/start") },
            { "action": "extract", "include": ["dom"] },
        ],
    });
    let created = api.post(&token, "/v1/jobs", &flow).await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
    let work = api.work();
    for tries in 0.. {
        let look = "SELECT error IS NOT DISTINCT FROM 'taken' FROM jobs";
        let lost: bool = sqlx::query_scalar(look).fetch_one(&pool).await.unwrap();
        if lost {
            break;
        }
        assert!(tries < 600, "the job was not taken over");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // Its runner writes what it still would.
    work.stop().await;
    // The flow's own, and none of a step.
    assert_eq!(count(&api, "requests").await, 1);
    assert_eq!(count(&api, "results").await, 1);
    api.shut_down().await;
}

/// The stored attempt of a flow that `persona` ran from a second after
/// `began` on, for eight seconds, to the page `last`.
fn flow_attempt(request: RequestId, persona: PersonaId, began: Timestamp, last: String) -> Attempt {
    Attempt {
        id: AttemptId::new(),
        request_id: request,
        n: 1,
        persona_id: Some(persona),
        engine: Some(Engine::Chromium),
        exit: None,
        render: Render::Browser,
        started_at: began + jiff::SignedDuration::from_secs(1),
        finished_at: began + jiff::SignedDuration::from_secs(9),
        status: Some(200),
        final_url: Some(last),
        redirects: Vec::new(),
        truncated: false,
        outcome: Outcome::Ok,
        block: None,
        timing: Timing::default(),
        seed: None,
        reason: None,
        patience_ms: None,
        is_final: false,
    }
}

/// F361: a flow that a worker began, that another one ends without running
/// it, and that cannot be planned any more (its `timeout_ms` is past what
/// this release takes) has its request ended all the same, by a cancel and by
/// the deadline. The page an earlier attempt was led to is counted then,
/// once; that of a site a step names was counted when the attempt began and
/// is not counted again. Whoever asks for the result is told the reason.
#[tokio::test]
async fn a_flow_that_cannot_be_planned_any_more_has_its_request_ended() {
    const NAMED: &str = "shop.named.test";
    let mut api = Api::start_with(1, 149, FAST, quick).await;
    let (key, token) = api
        .key_with(&[Scope::Jobs, Scope::Fetch], common::ROOMY)
        .await;
    let named = format!("http://{NAMED}/open");
    let flow = json!({
        "type": "flow", "level": 3, "pacing": { "profile": "patient" },
        "actions": [
            { "action": "goto", "url": Api::url("/visit/1") },
            { "action": "goto", "url": named },
        ],
    });
    let persona = api.lab.personas[0].id;
    let began = Timestamp::now() - jiff::SignedDuration::from_secs(20);
    let backend = &api.lab.backend;
    backend
        .dispatched(persona, NAMED, None, began)
        .await
        .unwrap();
    let mut jobs = Vec::new();
    for (change, state, reason, led) in [
        (
            "cancel_requested = true",
            "cancelled",
            "cancelled",
            "www.led-one.test",
        ),
        (
            "deadline = now()",
            "failed",
            "expired: waiting",
            "www.led-two.test",
        ),
        // Nothing ends it from outside: it is taken up again and refused.
        (
            "cancel_requested = false",
            "failed",
            "validation_failed",
            "www.led-zero.test",
        ),
    ] {
        let created = api.post(&token, "/v1/jobs", &flow).await;
        assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
        let job = created.json()["id"].as_str().unwrap().to_owned();
        let request = RequestId::new();
        let store = api.lab.store();
        store
            .requests()
            .insert(&RequestRecord {
                id: request,
                api_key_id: Some(key),
                job_id: Some(job.parse().unwrap()),
                session_id: None,
                url: Api::url("/visit/1"),
                method: "GET".to_owned(),
                domain: SITE.to_owned(),
                level: Level::Human,
                spec: flow.clone(),
                created_at: began,
                finished_at: None,
                outcome: None,
            })
            .await
            .unwrap();
        // The page it ended on led from the named site to a third one.
        let read = Attempt {
            redirects: vec![named.clone()],
            ..flow_attempt(request, persona, began, format!("http://{led}/"))
        };
        store.attempts().insert(&read).await.unwrap();
        for change in [
            "UPDATE job_items SET request_id = $2 WHERE job_id = $1::uuid AND seq = 0".to_owned(),
            format!(
                "UPDATE jobs SET spec = jsonb_set(spec, '{{timeout_ms}}', '999999999'), {change} \
                 WHERE id = $1::uuid AND $2::uuid IS NOT NULL"
            ),
        ] {
            let changed = sqlx::query(sqlx::AssertSqlSafe(change))
                .bind(&job)
                .bind(request.as_uuid())
                .execute(store.pool())
                .await
                .unwrap();
            assert_eq!(changed.rows_affected(), 1);
        }
        jobs.push((job, request, state, reason));
    }
    let work = api.work();
    for (job, request, state, reason) in jobs {
        let done = api.job_until(&token, &job, ended).await;
        assert_eq!(done["state"], state, "{done}");
        let result = api.get(&token, &format!("/v1/results/{request}")).await;
        assert_eq!(result.status, StatusCode::OK, "{:?}", result.json());
        assert_eq!(result.json()["reason"], reason, "{:?}", result.json());
        assert_eq!(result.json()["pacing"]["applied"], "patient");
        let stored: Option<(bool, Option<String>, String, Option<String>)> = sqlx::query_as(
            "SELECT request.finished_at IS NOT NULL, request.outcome,
                    result.outcome, result.reason
             FROM requests request JOIN results result ON result.request_id = request.id
             WHERE request.id = $1",
        )
        .bind(request.as_uuid())
        .fetch_optional(api.lab.store().pool())
        .await
        .unwrap();
        let error = "provider_error".to_owned();
        let end = (true, Some(error.clone()), error, Some(reason.to_owned()));
        assert_eq!(stored, Some(end), "{done}");
    }
    let flows = api.lab.chromium.with(|sidecar| sidecar.flows.len());
    assert_eq!(flows, 0);
    let counted: Vec<(String, i32)> = sqlx::query_as(
        "SELECT domain, requests_today FROM persona_domain_state
         WHERE persona_id = $1 ORDER BY domain",
    )
    .bind(persona.as_uuid())
    .fetch_all(api.lab.store().pool())
    .await
    .unwrap();
    let once = [
        "shop.named.test",
        "www.led-one.test",
        "www.led-two.test",
        "www.led-zero.test",
    ];
    assert_eq!(counted, once.map(|host| (host.to_owned(), 1)));
    work.stop().await;
    api.shut_down().await;
}

/// F323: a flow goes to a second site; its server went away once the attempt
/// was stored, and its key was disabled before the next one began. Its
/// request ends with the flow's steps known, so that the page of the second
/// site, counted when the attempt began, is not counted again. Nor is it
/// when the request cannot be ended, now or ever (F384): the flow's first
/// step is not taken for a page then.
async fn flow_of_a_disabled_key(refused: &str) {
    const OTHER: &str = "shop.other.test";
    let mut api = Api::start_with(1, 149, FAST, quick).await;
    let (key, token) = api.key_with(&[Scope::Jobs], common::ROOMY).await;
    let elsewhere = format!("http://{OTHER}/open");
    let flow = json!({
        "type": "flow", "level": 3,
        "actions": [
            { "action": "goto", "url": Api::url("/visit/1") },
            { "action": "goto", "url": elsewhere },
        ],
    });
    let created = api.post(&token, "/v1/jobs", &flow).await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
    let job = created.json()["id"].as_str().unwrap().to_owned();

    // What such a server leaves: both sites counted as the attempt began,
    // the request with its attempt, and the first item naming it.
    let persona = api.lab.personas[0].id;
    let request = RequestId::new();
    let began = Timestamp::now() - jiff::SignedDuration::from_secs(20);
    for host in [SITE, OTHER] {
        let backend = &api.lab.backend;
        backend
            .dispatched(persona, host, None, began)
            .await
            .unwrap();
    }
    let store = api.lab.store();
    store
        .requests()
        .insert(&RequestRecord {
            id: request,
            api_key_id: Some(key),
            job_id: Some(job.parse().unwrap()),
            session_id: None,
            url: Api::url("/visit/1"),
            method: "GET".to_owned(),
            domain: SITE.to_owned(),
            level: Level::Human,
            spec: flow.clone(),
            created_at: began,
            finished_at: None,
            outcome: None,
        })
        .await
        .unwrap();
    let read = flow_attempt(request, persona, began, elsewhere);
    store.attempts().insert(&read).await.unwrap();
    for change in [
        "UPDATE job_items SET request_id = $2 WHERE job_id = $1::uuid AND seq = 0",
        "UPDATE api_keys SET disabled_at = now() WHERE id = \
         (SELECT api_key_id FROM requests WHERE job_id = $1::uuid AND id = $2)",
    ] {
        let changed = sqlx::query(change)
            .bind(&job)
            .bind(request.as_uuid())
            .execute(store.pool())
            .await
            .unwrap();
        assert_eq!(changed.rows_affected(), 1, "{change}");
    }
    refuse_one(&api, "results", refused).await;

    let work = api.work();
    let mut end: Option<(Option<String>, Option<String>)> = None;
    for _ in 0..200 {
        end = sqlx::query_as(
            "SELECT job.error, result.reason FROM jobs job
             LEFT JOIN results result ON result.request_id = $2
             WHERE job.id = $1::uuid AND job.finished_at IS NOT NULL",
        )
        .bind(&job)
        .bind(request.as_uuid())
        .fetch_optional(store.pool())
        .await
        .unwrap();
        if end.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let counted: Vec<(String, i32)> = sqlx::query_as(
        "SELECT domain, requests_today FROM persona_domain_state
         WHERE persona_id = $1 AND domain = ANY($2) ORDER BY domain",
    )
    .bind(persona.as_uuid())
    .bind([SITE, OTHER])
    .fetch_all(store.pool())
    .await
    .unwrap();
    let once = |host: &str| (host.to_owned(), 1);
    let mut both = [once(SITE), once(OTHER)];
    both.sort();
    assert_eq!(counted, both);
    let why = Some("key_disabled".to_owned());
    // The next claim ended both, or the flow ended without its request.
    let (told, tries) = if refused == NOT_NOW {
        (why.clone(), 2)
    } else {
        (None, 1)
    };
    assert_eq!(end, Some((why, told)));
    assert_eq!(tried(&api, "results").await, tries);
    work.stop().await;
    api.shut_down().await;
}

#[tokio::test]
async fn a_flow_of_a_disabled_key_counts_no_page_twice() {
    flow_of_a_disabled_key(NOT_NOW).await;
}

#[tokio::test]
async fn a_flow_of_a_disabled_key_that_ends_without_its_request_counts_no_page_twice() {
    flow_of_a_disabled_key(NEVER).await;
}

/// Has the site's one persona read a page: it reads no other for a minute.
async fn persona_has_read(api: &Api, token: &str) {
    pages(api, "/visit", page("A page")).await;
    let first = json!({
        "type": "batch",
        "urls": [Api::url("/visit/1")],
        "defaults": { "level": 1, "pacing": one_seat(60_000) },
    });
    let first = api.post(token, "/v1/jobs", &first).await.json();
    api.job_until(token, first["id"].as_str().unwrap(), ended)
        .await;
}

/// A flow that waits in the scheduler for that persona
/// ([`persona_has_read`]); its request is written.
async fn flow_that_waits(api: &Api, token: &str) -> String {
    let flow = json!({
        "type": "flow", "level": 3, "pacing": one_seat(60_000),
        "actions": [{ "action": "goto", "url": Api::url("/visit/2") }],
    });
    let flow = api.post(token, "/v1/jobs", &flow).await.json();
    let job = flow["id"].as_str().unwrap().to_owned();
    for _ in 0..600 {
        if !requests_of(api, &job).await.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(first_claims(api, &job).await, 1);
    job
}

/// The requests of a job, each with the reason of its result, if any.
async fn requests_of(api: &Api, job: &str) -> Vec<(String, Option<String>)> {
    sqlx::query_as(
        "SELECT request.id::text, result.reason FROM requests request
         LEFT JOIN results result ON result.request_id = request.id
         WHERE request.job_id = $1::uuid",
    )
    .bind(job)
    .fetch_all(api.lab.store().pool())
    .await
    .unwrap()
}

/// A database that cannot run the statement now (a serialization failure).
const NOT_NOW: &str = "40001";
/// A database that refuses the statement for what it is.
const NEVER: &str = "P0001";

/// Has the database refuse the next row of `table`, once, with that
/// SQLSTATE.
async fn refuse_one(api: &Api, table: &str, code: &str) {
    for statement in [
        format!("CREATE SEQUENCE refused_{table}"),
        format!(
            "CREATE FUNCTION refuse_{table}() RETURNS trigger LANGUAGE plpgsql AS
             $$ BEGIN
                 IF nextval('refused_{table}') = 1 THEN
                     RAISE EXCEPTION 'refused' USING ERRCODE = '{code}';
                 END IF;
                 RETURN NEW;
             END $$"
        ),
        format!(
            "CREATE TRIGGER refuse_one BEFORE INSERT ON {table}
             FOR EACH ROW EXECUTE FUNCTION refuse_{table}()"
        ),
    ] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(statement))
            .execute(api.lab.store().pool())
            .await
            .unwrap();
    }
}

/// How many rows of `table` were tried since [`refuse_one`], the refused one
/// among them; the count starts again.
async fn tried(api: &Api, table: &str) -> i64 {
    let pool = api.lab.store().pool();
    let count = format!("SELECT nextval('refused_{table}') - 1");
    sqlx::query_scalar(sqlx::AssertSqlSafe(count))
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Review of F317: a flow that a worker began and another one ends without
/// running it has its request ended like a batch's and a crawl's, which is
/// where what its attempts were led to is written down.
#[tokio::test]
async fn a_flow_that_is_cancelled_after_a_restart_has_its_request_ended() {
    let mut api = Api::start_with(1, 149, FAST, quick).await;
    let token = api.key(&[Scope::Jobs]).await;
    let work = api.work();
    persona_has_read(&api, &token).await;
    let job = flow_that_waits(&api, &token).await;
    work.stop().await;
    let cancel = format!("/v1/jobs/{job}/cancel");
    let cancelled = api.post(&token, &cancel, &json!({})).await;
    assert!(cancelled.status.is_success(), "{:?}", cancelled.json());
    let work = api.work();
    let done = api.job_until(&token, &job, ended).await;
    assert_eq!(done["state"], "cancelled", "{done}");
    let requests = requests_of(&api, &job).await;
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert_eq!(requests[0].1.as_deref(), Some("cancelled"));
    work.stop().await;
    api.shut_down().await;
}

/// F385: the last item of a flow that was ended before it ran, or that
/// failed, names the flow's request, whichever run it was; one whose request
/// was never written names none.
#[tokio::test]
async fn the_last_item_of_a_flow_that_did_not_run_names_its_request() {
    let mut api = Api::start_with(1, 149, FAST, quick).await;
    let token = api.key(&[Scope::Jobs]).await;
    let pool = api.lab.store().pool().clone();
    let work = api.work();
    let named = async |job: &str| -> Vec<Value> {
        let items = api.job_items(&token, job).await;
        items
            .iter()
            .map(|item| item["request_id"].clone())
            .collect()
    };

    // Cancelled in its first run, while it waits for the persona.
    persona_has_read(&api, &token).await;
    let first = flow_that_waits(&api, &token).await;
    let cancel = format!("/v1/jobs/{first}/cancel");
    let cancelled = api.post(&token, &cancel, &json!({})).await;
    assert!(cancelled.status.is_success(), "{:?}", cancelled.json());
    let done = api.job_until(&token, &first, ended).await;
    assert_eq!(done["state"], "cancelled", "{done}");
    let requests = requests_of(&api, &first).await;
    assert_eq!(requests[0].1.as_deref(), Some("cancelled"));
    assert_eq!(named(&first).await, [Value::Null, json!(requests[0].0)]);

    // Taken up again by a server that cannot read its steps any more.
    let second = flow_that_waits(&api, &token).await;
    work.stop().await;
    sqlx::query("UPDATE jobs SET spec = '{\"type\": \"flow\"}' WHERE id = $1::uuid")
        .bind(&second)
        .execute(&pool)
        .await
        .unwrap();
    left_by_its_server(&api, &second).await;
    let work = api.work();
    let done = api.job_until(&token, &second, ended).await;
    assert_eq!(done["error"], "validation_failed", "{done}");
    let requests = requests_of(&api, &second).await;
    assert_eq!(requests[0].1.as_deref(), Some("validation_failed"));
    assert_eq!(named(&second).await, [Value::Null, json!(requests[0].0)]);
    work.stop().await;

    // Refused before a request was written.
    let flow = json!({
        "type": "flow", "level": 3,
        "actions": [{ "action": "goto", "url": Api::url("/visit/3") }],
    });
    let third = api.post(&token, "/v1/jobs", &flow).await.json();
    let third = third["id"].as_str().unwrap().to_owned();
    sqlx::query("UPDATE jobs SET spec = '{\"type\": \"flow\"}' WHERE id = $1::uuid")
        .bind(&third)
        .execute(&pool)
        .await
        .unwrap();
    let work = api.work();
    let done = api.job_until(&token, &third, ended).await;
    assert_eq!(done["error"], "validation_failed", "{done}");
    assert_eq!(named(&third).await, [Value::Null, Value::Null]);
    work.stop().await;
    api.shut_down().await;
}

/// Asks for the next claim of a job that was given back as `error`.
async fn claimed_again(api: &Api, job: &str) {
    let changed = sqlx::query(
        "UPDATE jobs SET paused_until = now() - interval '1 second'
         WHERE id = $1::uuid AND state = 'paused'",
    )
    .bind(job)
    .execute(api.lab.store().pool())
    .await
    .unwrap();
    assert_eq!(changed.rows_affected(), 1);
}

/// Whether a job has ended or was given back because something failed.
fn ended_or_given_back(job: &Value) -> bool {
    ended(job) || job["paused"]["reason"] == "error"
}

/// F383: the request of a flow that is over cannot be ended now. The job is
/// not ended either, as nobody would end the request after it; the next
/// claim ends both.
#[tokio::test]
async fn a_flow_whose_request_could_not_be_ended_is_tried_again() {
    let mut api = Api::start_with(1, 149, FAST, quick).await;
    let token = api.key(&[Scope::Jobs]).await;
    let work = api.work();
    persona_has_read(&api, &token).await;
    let job = flow_that_waits(&api, &token).await;
    work.stop().await;
    refuse_one(&api, "results", NOT_NOW).await;
    let cancel = format!("/v1/jobs/{job}/cancel");
    let cancelled = api.post(&token, &cancel, &json!({})).await;
    assert!(cancelled.status.is_success(), "{:?}", cancelled.json());

    let work = api.work();
    let given_back = api.job_until(&token, &job, ended_or_given_back).await;
    assert_eq!(given_back["state"], "paused", "{given_back}");
    claimed_again(&api, &job).await;
    let done = api.job_until(&token, &job, ended).await;
    assert_eq!(done["state"], "cancelled", "{done}");
    let requests = requests_of(&api, &job).await;
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert_eq!(requests[0].1.as_deref(), Some("cancelled"));
    work.stop().await;
    api.shut_down().await;
}

/// F383: a request the database refuses to end for what it is would be
/// refused at every claim. The flow ends without it, and whoever asks for
/// the result is told what ended the flow.
#[tokio::test]
async fn a_flow_whose_request_can_never_be_ended_ends_without_it() {
    let mut api = Api::start_with(1, 149, FAST, quick).await;
    let token = api.key(&[Scope::Jobs, Scope::Fetch]).await;
    let work = api.work();
    persona_has_read(&api, &token).await;
    let job = flow_that_waits(&api, &token).await;
    work.stop().await;
    refuse_one(&api, "results", NEVER).await;
    let cancel = format!("/v1/jobs/{job}/cancel");
    let cancelled = api.post(&token, &cancel, &json!({})).await;
    assert!(cancelled.status.is_success(), "{:?}", cancelled.json());

    let work = api.work();
    let done = api.job_until(&token, &job, ended_or_given_back).await;
    assert_eq!(done["state"], "cancelled", "{done}");
    assert_eq!(tried(&api, "results").await, 1);
    let requests = requests_of(&api, &job).await;
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert_eq!(requests[0].1, None);
    let result = api
        .get(&token, &format!("/v1/results/{}", requests[0].0))
        .await;
    assert_eq!(result.status, StatusCode::OK, "{:?}", result.json());
    assert_eq!(result.json()["outcome"], "provider_error");
    work.stop().await;
    api.shut_down().await;
}

/// F383, review: a flow ran and nothing says so, as its attempt was refused
/// by the database. That its request cannot be ended now is no reason to give
/// the job back: the next claim would run the flow again.
#[tokio::test]
async fn a_flow_that_ran_is_not_run_again_to_end_its_request() {
    let mut api = Api::start_with(1, 149, BROWSER_FAST, quick).await;
    let token = api.key(&[Scope::Jobs, Scope::Fetch]).await;
    refuse_one(&api, "attempts", NEVER).await;
    refuse_one(&api, "results", NOT_NOW).await;
    let flow = json!({
        "type": "flow", "level": 3,
        "actions": [{ "action": "goto", "url": Api::url("/start") }],
    });
    let created = api.post(&token, "/v1/jobs", &flow).await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
    let job = created.json()["id"].as_str().unwrap().to_owned();

    let work = api.work();
    let done = api.job_until(&token, &job, ended_or_given_back).await;
    assert_eq!(done["state"], "failed", "{done}");
    assert_eq!(done["error"], "internal", "{done}");
    assert_eq!(tried(&api, "attempts").await, 1);
    assert_eq!(tried(&api, "results").await, 1);
    let flows = api.lab.chromium.with(|sidecar| sidecar.flows.len());
    assert_eq!(flows, 1);
    // Its last item names the request, and says what became of it.
    let request = &api.job_items(&token, &job).await[1]["request_id"];
    let request = request.as_str().unwrap();
    let result = api.get(&token, &format!("/v1/results/{request}")).await;
    assert_eq!(result.status, StatusCode::OK, "{:?}", result.json());
    assert_eq!(result.json()["outcome"], "provider_error");
    work.stop().await;
    api.shut_down().await;
}

/// F395: a flow acted, and then neither its attempt, nor the end of its
/// request, nor the ends of its steps could be written. The job is given back
/// with nothing but the mark; its next claim does not run the flow again.
#[tokio::test]
async fn a_flow_that_acted_is_not_run_again_when_nothing_of_its_end_was_written() {
    let mut api = Api::start_with(1, 149, BROWSER_FAST, quick).await;
    let token = api.key(&[Scope::Jobs, Scope::Fetch]).await;
    refuse_one(&api, "attempts", NEVER).await;
    refuse_one(&api, "results", NOT_NOW).await;
    refuse_first(&api, "job_items").await;
    let created = api.post(&token, "/v1/jobs", &ordering()).await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
    let job = created.json()["id"].as_str().unwrap().to_owned();

    let work = api.work();
    let given_back = api.job_until(&token, &job, ended_or_given_back).await;
    assert_eq!(given_back["state"], "paused", "{given_back}");
    let requests = requests_of(&api, &job).await;
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert_eq!(requests[0].1, None, "nothing says how it ended");
    claimed_again(&api, &job).await;
    let done = api.job_until(&token, &job, ended).await;
    assert_eq!(done["state"], "failed", "{done}");
    let items = api.job_items(&token, &job).await;
    assert_eq!(items[3]["error"], "flow_acted", "{items:?}");
    assert_eq!(items[3]["request_id"], requests[0].0.as_str());
    let reason = reason_of(&api, &requests[0].0).await;
    assert_eq!(reason.as_deref(), Some("flow_acted"));
    let flows = api.lab.chromium.with(|sidecar| sidecar.flows.len());
    assert_eq!(flows, 1);
    work.stop().await;
    api.shut_down().await;
}

/// The request of the first item of a job, once it is written.
async fn first_request(api: &Api, job: &str) -> String {
    for _ in 0..600 {
        let request: Option<String> = sqlx::query_scalar(
            "SELECT request.id::text FROM job_items item
             JOIN requests request ON request.id = item.request_id
             WHERE item.job_id = $1::uuid AND item.seq = 0",
        )
        .bind(job)
        .fetch_optional(api.lab.store().pool())
        .await
        .unwrap();
        if let Some(request) = request {
            return request;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("no item of {job} was given a request");
}

/// The reason of a request's result, if it has one.
async fn reason_of(api: &Api, request: &str) -> Option<String> {
    sqlx::query_scalar("SELECT reason FROM results WHERE request_id = $1::uuid")
        .bind(request)
        .fetch_optional(api.lab.store().pool())
        .await
        .unwrap()
        .flatten()
}

/// F660: of equal requests at one moment one visits the page and the others
/// are answered from what it stored (F52). Those are no pages of the key's
/// day: a fetch, one that is carried on as a job, and a job's page.
#[tokio::test]
async fn a_request_that_joined_an_equal_one_costs_no_page_of_the_day() {
    // The second bound is over while the page is read.
    for wall in [Duration::from_secs(180), Duration::from_millis(300)] {
        let mut api = Api::start_with(2, 149, FAST, |config| {
            quick(config);
            config.scheduler.sync_wall_time = HumanDuration::new(wall);
        })
        .await;
        let (hold, mut answer) = hold_back();
        let hold = std::sync::Mutex::new(Some(hold));
        Mock::given(method("GET"))
            .and(path("/equal/1"))
            .respond_with(move |_: &wiremock::Request| {
                let first = hold.lock().unwrap().take();
                if let Some(hold) = first {
                    hold();
                }
                page("One")
            })
            .mount(&api.lab.site)
            .await;
        pages(&api, "/equal", page("Another")).await;
        let limits = KeyLimits {
            daily_page_budget: Some(3),
            ..common::ROOMY
        };
        let (key, token) = api.key_with(&[Scope::Jobs, Scope::Fetch], limits).await;
        common::clear_of_midnight().await;
        let work = api.work();
        let ask_for = |url: String, ttl: u64| json!({ "url": url, "level": 1, "include": ["raw"], "cache_ttl_s": ttl });
        let send = |body: &Value| {
            let router = api.router.clone();
            let sent = request(Method::POST, "/v1/fetch", Some(&token), Some(body));
            tokio::spawn(async move { ask(&router, sent).await })
        };
        // The result of a fetch, also of one that is carried on.
        let result = async |reply: Reply| {
            let body = reply.json();
            if reply.status == StatusCode::OK {
                return body;
            }
            assert_eq!(reply.status, StatusCode::ACCEPTED, "{body}");
            let job = body["job_id"].as_str().unwrap();
            api.job_until(&token, job, ended).await;
            let id = body["id"].as_str().unwrap();
            api.get(&token, &format!("/v1/results/{id}")).await.json()
        };
        // A request is written once its page is counted.
        let begun = async |requests: i64| {
            for _ in 0..600 {
                if count(&api, "requests").await == requests {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            panic!("{requests} requests never began");
        };

        let asking = ask_for(Api::url("/equal/1"), 600);
        let first = send(&asking);
        answer.asked().await;
        let second = send(&asking);
        begun(2).await;
        let batch = json!({
            "type": "batch", "urls": [Api::url("/equal/1")],
            "defaults": { "level": 1, "include": ["raw"], "cache_ttl_s": 600 },
        });
        let batch = api.post(&token, "/v1/jobs", &batch).await.json();
        let job = batch["id"].as_str().unwrap();
        begun(3).await;
        // Both are carried on before the page is answered, where they are.
        let carried_on = wall < Duration::from_secs(1);
        while carried_on && !(first.is_finished() && second.is_finished()) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        answer.go();

        let first = result(first.await.unwrap()).await;
        let second = result(second.await.unwrap()).await;
        let done = api.job_until(&token, job, ended).await;
        assert_eq!(done["state"], "succeeded", "{done}");
        let items = api.job_items(&token, job).await;
        let third = items[0]["request_id"].as_str().unwrap();
        let third = api.get(&token, &format!("/v1/results/{third}")).await;
        assert_eq!(first["cached"], false, "{first}");
        assert_eq!(second["cached"], true, "{second}");
        assert_eq!(third.json()["cached"], true, "{:?}", third.json());
        assert_eq!(asked(&api, "/equal").await, ["/equal/1"]);

        // One page of three is used up, as the store says too.
        for path in ["/equal/2", "/equal/3"] {
            let reply = send(&ask_for(Api::url(path), 0)).await.unwrap();
            let read = result(reply).await;
            assert_eq!(read["outcome"], "ok", "{wall:?}: {read}");
        }
        let refused = send(&ask_for(Api::url("/equal/4"), 0)).await.unwrap();
        refused.problem(StatusCode::TOO_MANY_REQUESTS, "budget_exhausted");
        let since = Timestamp::now() - jiff::SignedDuration::from_hours(1);
        let stored = api.lab.store().requests();
        assert_eq!(stored.count_for_key_since(key, since).await.unwrap(), 3);
        work.stop().await;
        api.shut_down().await;
    }
}

/// F391: an item of a batch or a crawl that waits is cancelled, and its
/// request cannot be ended now. The job is given back, and its next claim
/// ends both.
#[tokio::test]
async fn an_item_whose_request_could_not_be_ended_is_tried_again() {
    let scopes = [Scope::Jobs, Scope::Fetch, Scope::Crawl];
    for body in [
        json!({ "type": "batch", "urls": [Api::url("/visit/2")] }),
        json!({ "type": "crawl", "seeds": [Api::url("/visit/2")] }),
    ] {
        let mut api = Api::start_with(1, 149, FAST, quick).await;
        let token = api.key(&scopes).await;
        let work = api.work();
        persona_has_read(&api, &token).await;
        let mut body = body;
        body["defaults"] = json!({ "level": 1, "pacing": one_seat(60_000) });
        let created = api.post(&token, "/v1/jobs", &body).await;
        assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
        let job = created.json()["id"].as_str().unwrap().to_owned();
        let request = first_request(&api, &job).await;
        refuse_one(&api, "results", NOT_NOW).await;
        let cancel = format!("/v1/jobs/{job}/cancel");
        let cancelled = api.post(&token, &cancel, &json!({})).await;
        assert!(cancelled.status.is_success(), "{:?}", cancelled.json());

        let given_back = api.job_until(&token, &job, ended_or_given_back).await;
        assert_eq!(given_back["state"], "paused", "{given_back}");
        assert_eq!(reason_of(&api, &request).await, None);
        claimed_again(&api, &job).await;
        let done = api.job_until(&token, &job, ended).await;
        assert_eq!(done["state"], "cancelled", "{done}");
        let reason = reason_of(&api, &request).await;
        assert_eq!(reason.as_deref(), Some("cancelled"));
        work.stop().await;
        api.shut_down().await;
    }
}

/// F391: an item whose request the database refuses to end for what it is
/// ends without it, as every claim would be refused.
#[tokio::test]
async fn an_item_whose_request_can_never_be_ended_ends_without_it() {
    let mut api = Api::start_with(1, 149, FAST, quick).await;
    let token = api.key(&[Scope::Jobs, Scope::Fetch]).await;
    let work = api.work();
    persona_has_read(&api, &token).await;
    let batch = json!({
        "type": "batch", "urls": [Api::url("/visit/2")],
        "defaults": { "level": 1, "pacing": one_seat(60_000) },
    });
    let batch = api.post(&token, "/v1/jobs", &batch).await.json();
    let job = batch["id"].as_str().unwrap().to_owned();
    let request = first_request(&api, &job).await;
    refuse_one(&api, "results", NEVER).await;
    let cancel = format!("/v1/jobs/{job}/cancel");
    let cancelled = api.post(&token, &cancel, &json!({})).await;
    assert!(cancelled.status.is_success(), "{:?}", cancelled.json());

    let done = api.job_until(&token, &job, ended_or_given_back).await;
    assert_eq!(done["state"], "cancelled", "{done}");
    assert_eq!(tried(&api, "results").await, 1);
    let result = api.get(&token, &format!("/v1/results/{request}")).await;
    assert_eq!(result.status, StatusCode::OK, "{:?}", result.json());
    assert_eq!(result.json()["reason"], "cancelled");
    work.stop().await;
    api.shut_down().await;
}

/// F391: a page was read and nothing says so, as its attempt was refused by
/// the database. That its request cannot be ended now is no reason to give
/// the job back: the next claim would ask the site again.
#[tokio::test]
async fn a_page_that_was_asked_for_is_not_asked_again_to_end_its_request() {
    let mut api = Api::start_with(1, 149, FAST, quick).await;
    pages(&api, "/visit", page("A page")).await;
    let token = api.key(&[Scope::Jobs]).await;
    refuse_one(&api, "attempts", NEVER).await;
    refuse_one(&api, "results", NOT_NOW).await;
    let batch = json!({
        "type": "batch", "urls": [Api::url("/visit/1")], "defaults": { "level": 1 },
    });
    let batch = api.post(&token, "/v1/jobs", &batch).await.json();
    let job = batch["id"].as_str().unwrap().to_owned();
    let work = api.work();
    let done = api.job_until(&token, &job, ended_or_given_back).await;
    assert_eq!(done["state"], "failed", "{done}");
    assert_eq!(tried(&api, "attempts").await, 1);
    assert_eq!(tried(&api, "results").await, 1);
    assert_eq!(asked(&api, "/visit").await, ["/visit/1"]);
    work.stop().await;
    api.shut_down().await;
}

/// F394: a page fails inside Kage. Its request ends with its item, in a crawl
/// as in a batch.
#[tokio::test]
async fn the_request_of_a_page_that_failed_ends_with_it() {
    let mut api = Api::start_with(1, 149, FAST, quick).await;
    pages(&api, "/visit", page("A page")).await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let work = api.work();
    for statement in [
        "CREATE FUNCTION refuse_attempt() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN RAISE EXCEPTION 'refused'; END $$",
        "CREATE TRIGGER refuse_attempt BEFORE INSERT ON attempts
         FOR EACH ROW EXECUTE FUNCTION refuse_attempt()",
    ] {
        let pool = api.lab.store().pool();
        sqlx::query(statement).execute(pool).await.unwrap();
    }
    let defaults = json!({ "level": 1 });
    for body in [
        json!({ "type": "batch", "urls": [Api::url("/visit/1")], "defaults": defaults }),
        json!({ "type": "crawl", "seeds": [Api::url("/visit/2")], "defaults": defaults }),
    ] {
        let created = api.post(&token, "/v1/jobs", &body).await;
        assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
        let job = created.json()["id"].as_str().unwrap().to_owned();
        let done = api.job_until(&token, &job, ended_or_given_back).await;
        assert_eq!(done["state"], "failed", "{done}");
        let items = api.job_items(&token, &job).await;
        assert_eq!(items[0]["error"], "internal", "{items:?}");
        let request = items[0]["request_id"].as_str().unwrap();
        let reason = reason_of(&api, request).await;
        assert_eq!(reason.as_deref(), Some("internal"), "{done}");
    }

    // Neither the request nor the item could be ended with the page: the
    // crawl's next claim ends both.
    refuse_one(&api, "results", NOT_NOW).await;
    refuse_first(&api, "job_items").await;
    let crawl = json!({
        "type": "crawl", "seeds": [Api::url("/visit/3")], "defaults": defaults,
    });
    let created = api.post(&token, "/v1/jobs", &crawl).await;
    let job = created.json()["id"].as_str().unwrap().to_owned();
    let given_back = api.job_until(&token, &job, ended_or_given_back).await;
    assert_eq!(given_back["state"], "paused", "{given_back}");
    claimed_again(&api, &job).await;
    let done = api.job_until(&token, &job, ended).await;
    assert_eq!(done["state"], "failed", "{done}");
    let items = api.job_items(&token, &job).await;
    assert_eq!(items[0]["error"], "interrupted", "{items:?}");
    let request = items[0]["request_id"].as_str().unwrap();
    let reason = reason_of(&api, request).await;
    assert_eq!(reason.as_deref(), Some("interrupted"), "{done}");
    work.stop().await;
    api.shut_down().await;
}

/// Has every proxy of the lab lead to the lab's site for another host too.
fn also_serves(api: &Api, host: &str) {
    for proxy in &api.lab.proxies {
        proxy.route(&format!("{host}:80"), *api.lab.site.address());
    }
}

/// Waits until the site was asked for `count` pages under `prefix`.
async fn until_asked(api: &Api, prefix: &str, count: usize) {
    for _ in 0..600 {
        if asked(api, prefix).await.len() >= count {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the site was not asked for {count} pages under {prefix}");
}

/// F391: a batch is cancelled while one page is read and another waits, and
/// the request of the one that waits cannot be ended now. The page under way
/// is finished and kept before the job is given back, and is not asked for
/// again.
#[tokio::test]
async fn a_page_under_way_is_kept_when_another_items_request_cannot_be_ended() {
    let mut api = Api::start_with(1, 149, FAST, quick).await;
    let token = api.key(&[Scope::Jobs]).await;
    let slow = page("Slow").set_delay(Duration::from_secs(5));
    pages(&api, "/slow", slow).await;
    also_serves(&api, "shop.other.test");
    let work = api.work();
    persona_has_read(&api, &token).await;
    let batch = json!({
        "type": "batch",
        "urls": [Api::url("/visit/2"), "http://shop.other.test/slow/1"],
        "defaults": { "level": 1, "pacing": one_seat(60_000) },
    });
    let batch = api.post(&token, "/v1/jobs", &batch).await.json();
    let job = batch["id"].as_str().unwrap().to_owned();
    let request = first_request(&api, &job).await;
    until_asked(&api, "/slow", 1).await;
    refuse_one(&api, "results", NOT_NOW).await;
    let cancel = format!("/v1/jobs/{job}/cancel");
    let cancelled = api.post(&token, &cancel, &json!({})).await;
    assert!(cancelled.status.is_success(), "{:?}", cancelled.json());

    let given_back = api.job_until(&token, &job, ended_or_given_back).await;
    assert_eq!(given_back["state"], "paused", "{given_back}");
    let items = api.job_items(&token, &job).await;
    assert_eq!(items[1]["state"], "succeeded", "{}", items[1]);
    claimed_again(&api, &job).await;
    let done = api.job_until(&token, &job, ended).await;
    assert_eq!(done["state"], "cancelled", "{done}");
    assert_eq!(asked(&api, "/slow").await, ["/slow/1"]);
    let reason = reason_of(&api, &request).await;
    assert_eq!(reason.as_deref(), Some("cancelled"));
    work.stop().await;
    api.shut_down().await;
}

/// F662: a job is cancelled while it reads a page, the page fails inside
/// Kage, and its request cannot be ended now. No claim asks for a page of a
/// job that is over, so nothing speaks against giving the job back: its next
/// claim ends the request, which nobody would end otherwise.
#[tokio::test]
async fn the_request_of_a_page_that_failed_in_a_job_that_is_over_is_ended() {
    let urls = [Api::url("/visit/2"), "http://shop.other.test/held".into()];
    let defaults = json!({ "level": 1, "pacing": one_seat(60_000) });
    for body in [
        json!({ "type": "batch", "urls": urls, "defaults": defaults }),
        json!({ "type": "crawl", "seeds": urls, "max_depth": 0, "defaults": defaults }),
    ] {
        let mut api = Api::start_with(1, 149, FAST, quick).await;
        let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
        also_serves(&api, "shop.other.test");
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
        let work = api.work();
        persona_has_read(&api, &token).await;
        let created = api.post(&token, "/v1/jobs", &body).await;
        assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
        let job = created.json()["id"].as_str().unwrap().to_owned();
        answer.asked().await;
        // The request and the state of the item of a page, once it has both.
        let page_of = async |ends: &str, state: &str| -> String {
            for _ in 0..600 {
                let request: Option<String> = sqlx::query_scalar(
                    "SELECT request.id::text FROM job_items item
                     JOIN requests request ON request.id = item.request_id
                     WHERE item.job_id = $1::uuid AND item.state = $2
                       AND request.url LIKE '%' || $3",
                )
                .bind(&job)
                .bind(state)
                .bind(ends)
                .fetch_optional(api.lab.store().pool())
                .await
                .unwrap();
                if let Some(request) = request {
                    return request;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            panic!("{ends} never was {state}");
        };
        // The other page waits: its persona read the site just now.
        page_of("/visit/2", "running").await;
        let request = page_of("/held", "running").await;
        refuse_one(&api, "attempts", NEVER).await;
        refuse_one(&api, "results", NOT_NOW).await;
        sqlx::raw_sql(
            "DROP TRIGGER refuse_one ON results;
             CREATE TRIGGER refuse_one BEFORE INSERT ON results FOR EACH ROW
             WHEN (NEW.reason = 'internal') EXECUTE FUNCTION refuse_results()",
        )
        .execute(api.lab.store().pool())
        .await
        .unwrap();
        let cancel = format!("/v1/jobs/{job}/cancel");
        let cancelled = api.post(&token, &cancel, &json!({})).await;
        assert!(cancelled.status.is_success(), "{:?}", cancelled.json());
        // The worker knows of it once the page that waited is ended.
        page_of("/visit/2", "cancelled").await;
        answer.go();

        let given_back = api.job_until(&token, &job, ended_or_given_back).await;
        assert_eq!(given_back["state"], "paused", "{given_back}");
        assert_eq!(tried(&api, "results").await, 1);
        assert_eq!(reason_of(&api, &request).await, None);
        claimed_again(&api, &job).await;
        let done = api.job_until(&token, &job, ended).await;
        assert_eq!(done["state"], "cancelled", "{done}");
        let reason = reason_of(&api, &request).await;
        assert_eq!(reason.as_deref(), Some("cancelled"), "{done}");
        assert_eq!(asked(&api, "/held").await, ["/held"]);
        work.stop().await;
        api.shut_down().await;
    }
}

/// Review of F391: a crawl is cancelled while it reads a page of each of two
/// sites, and what it found on the first cannot be written. Nothing it finds
/// after that is written either, so that its next claim can read what it
/// knows, and ends it.
#[tokio::test]
async fn a_crawl_that_could_not_be_written_as_it_ended_ends_at_the_next_claim() {
    let mut api = Api::start_with(2, 149, FAST, quick).await;
    also_serves(&api, "shop.other.test");
    for number in [1, 2] {
        // Each says something else: links of a repeated page are not taken.
        let words: Vec<String> = (0..400).map(|word| format!("w{number}x{word}")).collect();
        let html = format!(
            "<!DOCTYPE html><html><head><title>{number}</title></head><body><p>{}</p>\
             <p><a href=\"/found/{number}\">more</a></p></body></html>",
            words.join(" "),
        );
        let slow = ResponseTemplate::new(200)
            .set_body_raw(html, "text/html; charset=utf-8")
            .set_delay(Duration::from_secs(5));
        Mock::given(method("GET"))
            .and(path(format!("/slow/{number}")))
            .respond_with(slow)
            .mount(&api.lab.site)
            .await;
    }
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let crawl = json!({
        "type": "crawl",
        "seeds": [Api::url("/slow/1"), "http://shop.other.test/slow/2"],
        "defaults": { "level": 1 },
    });
    let created = api.post(&token, "/v1/jobs", &crawl).await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
    let job = created.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();
    until_asked(&api, "/slow", 2).await;
    refuse_one(&api, "crawl_frontier", NOT_NOW).await;
    let cancel = format!("/v1/jobs/{job}/cancel");
    let cancelled = api.post(&token, &cancel, &json!({})).await;
    assert!(cancelled.status.is_success(), "{:?}", cancelled.json());

    let given_back = api.job_until(&token, &job, ended_or_given_back).await;
    assert_eq!(given_back["state"], "paused", "{given_back}");
    claimed_again(&api, &job).await;
    let done = api.job_until(&token, &job, ended).await;
    assert_eq!(done["state"], "cancelled", "{done}");
    let gaps: i64 = sqlx::query_scalar(
        "SELECT max(seq) + 1 - count(*) FROM crawl_frontier WHERE job_id = $1::uuid",
    )
    .bind(&job)
    .fetch_one(api.lab.store().pool())
    .await
    .unwrap();
    assert_eq!(gaps, 0);
    work.stop().await;
    api.shut_down().await;
}

/// F404: a job ends after an answer has read it and before that answer reads
/// its deliveries. The answer shows it as it was, without the event of its
/// end; the next one shows both.
#[tokio::test]
async fn a_job_that_ends_while_it_is_shown_is_shown_without_its_ends_event() {
    let mut api = Api::start_with(1, 149, FAST, quick).await;
    let token = api.key(&[Scope::Jobs]).await;
    let batch = json!({
        "type": "batch", "urls": [Api::url("/visit/1")], "defaults": { "level": 1 },
    });
    let batch = api.post(&token, "/v1/jobs", &batch).await.json();
    let job = batch["id"].as_str().unwrap().to_owned();
    // An event of its progress, and one of its end. Nobody works the job,
    // and nobody sends them.
    let event = |event: &str| {
        format!(
            "INSERT INTO webhook_deliveries
                 (id, job_id, event, origin, body, state, attempts, created_at)
             VALUES (gen_random_uuid(), '{job}', '{event}', 'http://hooks.test', '{{}}',
                     'delivered', 1, now())"
        )
    };
    let mut other = PgConnection::connect(&api.lab.db.url).await.unwrap();
    for statement in [
        format!("UPDATE jobs SET webhook_url = 'http://hooks.test/' WHERE id = '{job}'"),
        event("job.progress"),
        // The end holds the deliveries until the answer has read the job.
        "BEGIN; LOCK TABLE webhook_deliveries IN ACCESS EXCLUSIVE MODE".to_owned(),
        format!("UPDATE jobs SET state = 'succeeded', finished_at = now() WHERE id = '{job}'"),
        event("job.completed"),
    ] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(statement))
            .execute(&mut other)
            .await
            .unwrap();
    }
    let shown = async || api.get(&token, &format!("/v1/jobs/{job}")).await.json();
    let ends = async {
        for _ in 0..1000 {
            let waits: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE NOT granted
                                AND relation = 'webhook_deliveries'::regclass)",
            )
            .fetch_one(&mut other)
            .await
            .unwrap();
            if waits {
                sqlx::raw_sql("COMMIT").execute(&mut other).await.unwrap();
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("no answer read the deliveries");
    };
    let (before, ()) = tokio::join!(shown(), ends);
    let events = |job: &Value| -> Vec<Value> {
        let deliveries = job["webhook"]["deliveries"].as_array().unwrap().iter();
        deliveries.map(|one| one["type"].clone()).collect()
    };
    assert_eq!(before["state"], "queued", "{before}");
    assert_eq!(events(&before), ["job.progress"], "{before}");
    let after = shown().await;
    assert_eq!(after["state"], "succeeded", "{after}");
    let mut both = events(&after);
    both.sort_by_key(Value::to_string);
    assert_eq!(both, ["job.completed", "job.progress"], "{after}");
    api.shut_down().await;
}

/// What ends a job whose page was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EndedBy {
    Cancel,
    Deadline,
    DisabledKey,
    /// Nothing: its next claim goes on with it.
    ItsPages,
}

/// F393: the page of a job is read and its result stored, and the database
/// refuses `refused` until the job is given back, so that the item is not
/// written with it. The job is given back and is over at its next claim. Its
/// page's item ends by the result all the same, and nothing is asked for
/// again. The page is answered with `status`; a flow whose status is an error
/// stops at its second step, and a job that denies addresses is led to one of
/// them.
/// Returns the job's items.
async fn read_before_its_job_was_over(
    body: &Value,
    status: u16,
    refused: &str,
    by: EndedBy,
) -> Vec<Value> {
    let mut api = Api::start_with(1, 149, BROWSER_FAST, quick).await;
    let linked = ResponseTemplate::new(status).set_body_raw(
        article("Read").replace("</body>", "<a href=\"/read/2\">more</a></body>"),
        "text/html; charset=utf-8",
    );
    pages(&api, "/read", linked).await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let created = api.post(&token, "/v1/jobs", body).await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
    let job = created.json()["id"].as_str().unwrap().to_owned();
    let flow = body["type"] == "flow";
    let denied = body["deny"].is_array();
    if denied {
        let led = json!({
            "final_url": Api::url("/closed/1"), "dom_html": article("Closed"),
            "redirects": [{ "url": Api::url("/read/1"), "status": 302,
                            "location": Api::url("/closed/1") }],
        });
        api.lab.chromium.with(|sidecar| {
            sidecar.pages.insert(Api::url("/read/1"), led);
        });
    }
    let fails = denied || status >= 500;
    if flow && fails {
        let fail = json!({ "fail": { "index": 1, "error": "selector_not_found: #results" } });
        api.lab
            .chromium
            .with(|sidecar| sidecar.next_flows.push_back(fail));
    }
    // A crawl tries once more to record its page before it is given back.
    let times = if refused == "crawl_frontier" { 2 } else { 1 };
    refuse(&api, refused, times).await;
    let work = api.work();
    let given_back = api.job_until(&token, &job, ended_or_given_back).await;
    assert_eq!(given_back["state"], "paused", "{by:?} {given_back}");
    let pool = api.lab.store().pool();
    let outcomes: Vec<String> = sqlx::query_scalar(
        "SELECT result.outcome FROM results result
         JOIN requests request ON request.id = result.request_id
         WHERE request.job_id = $1::uuid",
    )
    .bind(&job)
    .fetch_all(pool)
    .await
    .unwrap();
    let outcome = if fails { "provider_error" } else { "ok" };
    assert_eq!(outcomes, [outcome], "{by:?}");

    match by {
        EndedBy::ItsPages => {}
        EndedBy::Cancel => {
            let cancel = format!("/v1/jobs/{job}/cancel");
            let cancelled = api.post(&token, &cancel, &json!({})).await;
            assert!(cancelled.status.is_success(), "{:?}", cancelled.json());
        }
        EndedBy::Deadline => {
            let over = "UPDATE jobs SET deadline = now() - interval '1 second'";
            sqlx::query(over).execute(pool).await.unwrap();
        }
        EndedBy::DisabledKey => {
            let disabled = "UPDATE api_keys SET disabled_at = now()";
            sqlx::query(disabled).execute(pool).await.unwrap();
        }
    }
    // A cancel ends the job's wait itself (F520).
    if !matches!(by, EndedBy::Cancel) {
        claimed_again(&api, &job).await;
    }
    for tries in 0.. {
        assert!(tries < 600, "the job did not end");
        let over: bool =
            sqlx::query_scalar("SELECT finished_at IS NOT NULL FROM jobs WHERE id = $1::uuid")
                .bind(&job)
                .fetch_one(pool)
                .await
                .unwrap();
        if over {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    sqlx::query("UPDATE api_keys SET disabled_at = NULL")
        .execute(pool)
        .await
        .unwrap();
    let items = api.job_items(&token, &job).await;
    let read = items.last().unwrap();
    let state = if fails { "failed" } else { "succeeded" };
    assert_eq!(read["state"], state, "{by:?} {read}");
    assert_eq!(read["outcome"], outcome, "{by:?} {read}");
    if flow {
        let flows = api.lab.chromium.with(|sidecar| sidecar.flows.len());
        assert_eq!(flows, 1, "{by:?}");
    } else if denied {
        let navigated = api.lab.chromium.with(|sidecar| sidecar.navigated.len());
        assert_eq!(navigated, 1, "{by:?}");
    } else {
        assert_eq!(asked(&api, "/read").await, ["/read/1"], "{by:?}");
    }
    // A crawl has the link on the page, unless its key was disabled or the
    // page is an error's.
    let known: i64 =
        sqlx::query_scalar("SELECT count(*) FROM crawl_frontier WHERE job_id = $1::uuid")
            .bind(&job)
            .fetch_one(pool)
            .await
            .unwrap();
    let links = match (body["type"].as_str(), by) {
        (Some("crawl"), EndedBy::DisabledKey) => 1,
        (Some("crawl"), _) => 1 + i64::from(status == 200 && !denied),
        _ => 0,
    };
    assert_eq!(known, links, "{by:?}");
    work.stop().await;
    api.shut_down().await;
    items
}

/// Has the database refuse the first write that ends an item (`job_items`),
/// that records a page of a crawl (`crawl_frontier`), or that adds a crawl's
/// third page to its items (`third_item`).
async fn refuse_first(api: &Api, what: &str) {
    refuse(api, what, 1).await;
}

/// The same for the first `times` of them.
async fn refuse(api: &Api, what: &str, times: u32) {
    let trigger = match what {
        "job_items" => {
            "CREATE TRIGGER refuse_end BEFORE UPDATE ON job_items FOR EACH ROW
             WHEN (NEW.finished_at IS NOT NULL) EXECUTE FUNCTION refuse_end()"
        }
        "crawl_frontier" => {
            "CREATE TRIGGER refuse_end BEFORE INSERT ON crawl_frontier FOR EACH ROW
             WHEN (NEW.state IN ('done', 'failed')) EXECUTE FUNCTION refuse_end()"
        }
        "third_item" => {
            "CREATE TRIGGER refuse_end BEFORE INSERT ON job_items FOR EACH ROW
             WHEN (NEW.seq = 2) EXECUTE FUNCTION refuse_end()"
        }
        other => panic!("nothing is refused for {other}"),
    };
    let function = format!(
        "CREATE FUNCTION refuse_end() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN
             IF nextval('refused_ends') <= {times} THEN
                 RAISE EXCEPTION 'refused' USING ERRCODE = '40001';
             END IF;
             RETURN NEW;
         END $$"
    );
    for statement in ["CREATE SEQUENCE refused_ends", &function, trigger] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(statement.to_owned()))
            .execute(api.lab.store().pool())
            .await
            .unwrap();
    }
}

/// F393: the request of an item that waits ends with its job, and the item
/// cannot be written with it. The result says why there is no page, and is
/// none of a page's own: the next claim ends the item as the job ended, with
/// the same reason (F397).
#[tokio::test]
async fn an_item_whose_request_ended_with_its_job_ends_as_the_job_does() {
    let pacing = one_seat(60_000);
    let defaults = json!({ "level": 1, "pacing": pacing });
    for body in [
        json!({ "type": "batch", "urls": [Api::url("/visit/2")], "defaults": defaults }),
        json!({ "type": "crawl", "seeds": [Api::url("/visit/2")], "defaults": defaults }),
        json!({
            "type": "flow", "level": 3, "pacing": pacing,
            "actions": [{ "action": "goto", "url": Api::url("/visit/2") }],
        }),
    ] {
        for over in [Over::Cancelled, Over::Expired] {
            let mut api = Api::start_with(1, 149, FAST, quick).await;
            let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
            let work = api.work();
            persona_has_read(&api, &token).await;
            let created = api.post(&token, "/v1/jobs", &body).await;
            assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
            let job = created.json()["id"].as_str().unwrap().to_owned();
            let request = first_request(&api, &job).await;
            work.stop().await;
            for seq in 0..=last_seq(&api, &job).await {
                put_off(&api, &job, seq, "domain_paused", -1.0).await;
            }
            refuse_first(&api, "job_items").await;
            if matches!(over, Over::Expired) {
                due_in_five_seconds(&api, &job).await;
            }
            let work = api.work();
            if matches!(over, Over::Cancelled) {
                let cancel = format!("/v1/jobs/{job}/cancel");
                let cancelled = api.post(&token, &cancel, &json!({})).await;
                assert!(cancelled.status.is_success(), "{:?}", cancelled.json());
            }
            let (state, said) = match over {
                Over::Cancelled => ("cancelled", "cancelled"),
                Over::Expired => ("failed", "expired: domain_paused"),
            };
            let given_back = api.job_until(&token, &job, ended_or_given_back).await;
            assert_eq!(given_back["state"], "paused", "{given_back}");
            assert_eq!(reason_of(&api, &request).await.as_deref(), Some(said));
            claimed_again(&api, &job).await;
            let done = api.job_until(&token, &job, ended).await;
            assert_eq!(done["state"], state, "{done}");
            for item in api.job_items(&token, &job).await {
                assert_eq!(item["state"], state, "{done} {item}");
                assert_eq!(item["error"], said, "{done} {item}");
                assert_eq!(item["outcome"], Value::Null, "{done} {item}");
            }
            work.stop().await;
            api.shut_down().await;
        }
    }
}

/// A job of each kind for a page that [`persona_has_read`]'s persona is not
/// free for.
fn one_of_each_kind() -> [Value; 3] {
    let pacing = one_seat(60_000);
    let defaults = json!({ "level": 1, "pacing": pacing });
    [
        json!({ "type": "batch", "urls": [Api::url("/visit/2")], "defaults": defaults }),
        json!({ "type": "crawl", "seeds": [Api::url("/visit/2")], "defaults": defaults }),
        json!({
            "type": "flow", "level": 3, "pacing": pacing,
            "actions": [{ "action": "goto", "url": Api::url("/visit/2") }],
        }),
    ]
}

/// The state, the error and the outcome of a job's items, once it has ended.
async fn ends_of(api: &Api, job: &str) -> Vec<(String, Option<String>, Option<String>)> {
    let pool = api.lab.store().pool();
    for _ in 0..600 {
        let over: bool =
            sqlx::query_scalar("SELECT finished_at IS NOT NULL FROM jobs WHERE id = $1::uuid")
                .bind(job)
                .fetch_one(pool)
                .await
                .unwrap();
        if over {
            return sqlx::query_as(
                "SELECT state, error, outcome FROM job_items WHERE job_id = $1::uuid",
            )
            .bind(job)
            .fetch_all(pool)
            .await
            .unwrap();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the job did not end");
}

/// F434 with F393: the request of a job that lost its workers was ended with
/// it, and the item could not be written. That result is no page's either: the
/// key is disabled before the next claim, and the item ends as its job does.
#[tokio::test]
async fn an_item_whose_request_says_worker_lost_ends_as_the_job_does() {
    for body in one_of_each_kind() {
        let mut api = Api::start_with(1, 149, FAST, |config| {
            quick(config);
            // The claim whose write fails is followed by the test's word only.
            config.jobs.lease = HumanDuration::from_secs(600);
        })
        .await;
        let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
        let pool = api.lab.store().pool().clone();
        let work = api.work();
        persona_has_read(&api, &token).await;
        let created = api.post(&token, "/v1/jobs", &body).await;
        assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
        let job = created.json()["id"].as_str().unwrap().to_owned();
        let request = first_request(&api, &job).await;
        work.stop().await;
        refuse_first(&api, "job_items").await;
        let lost = "UPDATE jobs SET lost_leases = 5, state = 'running', paused_until = NULL
                    WHERE finished_at IS NULL";
        sqlx::query(lost).execute(&pool).await.unwrap();
        let work = api.work();
        let mut refused = false;
        for _ in 0..600 {
            // Its end was tried and refused: a sequence takes nothing back.
            refused = sqlx::query_scalar("SELECT is_called FROM refused_ends")
                .fetch_one(&pool)
                .await
                .unwrap();
            if refused {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(refused, "{body}");
        let said = reason_of(&api, &request).await;
        assert_eq!(said.as_deref(), Some("worker_lost"), "{body}");

        for next in [
            "UPDATE api_keys SET disabled_at = now()",
            "UPDATE jobs SET lease_until = now() - interval '1 hour' WHERE finished_at IS NULL",
        ] {
            sqlx::query(next).execute(&pool).await.unwrap();
        }
        for end in ends_of(&api, &job).await {
            let as_the_job = ("failed".to_owned(), Some("key_disabled".to_owned()), None);
            assert_eq!(end, as_the_job, "{body}");
        }
        work.stop().await;
        api.shut_down().await;
    }
}

/// F434: a job of any kind that lost its workers ends, and one that is
/// cancelled or past its deadline by then ends as that.
#[tokio::test]
async fn a_job_of_any_kind_that_lost_its_workers_ends_as_what_ended_it() {
    let mut api = Api::start_with(1, 149, FAST, quick).await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let mut jobs = Vec::new();
    for body in one_of_each_kind() {
        let lost = json!("worker_lost");
        for (over, state, error, said) in [
            ("lost_leases = 4", "failed", lost.clone(), "worker_lost"),
            (
                "lost_leases = 8, cancel_requested = true",
                "cancelled",
                Value::Null,
                "cancelled",
            ),
            // To end it as that took five more workers down.
            (
                "lost_leases = 9, cancel_requested = true",
                "failed",
                lost,
                "worker_lost",
            ),
            (
                "lost_leases = 8, deadline = now() - interval '1 second'",
                "failed",
                Value::Null,
                "expired: waiting",
            ),
        ] {
            let created = api.post(&token, "/v1/jobs", &body).await;
            assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
            let job = created.json()["id"].as_str().unwrap().to_owned();
            // As the last worker left it.
            let left = format!(
                "UPDATE jobs SET {over}, state = 'running', worker = gen_random_uuid(),
                        lease_until = now() - interval '1 hour'
                 WHERE id = '{job}'"
            );
            sqlx::query(sqlx::AssertSqlSafe(left))
                .execute(api.lab.store().pool())
                .await
                .unwrap();
            jobs.push((job, over, state, error, said));
        }
    }
    let work = api.work();
    for (job, over, state, error, said) in jobs {
        let done = api.job_until(&token, &job, ended).await;
        assert_eq!(done["state"], state, "{over}: {done}");
        // A crawl says that its deadline came (F360).
        if done["type"] != "crawl" {
            assert_eq!(done["error"], error, "{over}: {done}");
        }
        for item in api.job_items(&token, &job).await {
            assert_eq!(item["state"], state, "{over}: {item}");
            assert_eq!(item["error"], said, "{over}: {item}");
        }
    }
    assert_eq!(asked(&api, "/visit").await.len(), 0);
    work.stop().await;
    api.shut_down().await;
}

/// F393: an item that is only just begun as its job is cancelled finds the
/// result its request was ended with, and the database cut the write that
/// ended the item. It ends as its job does, not as a page that failed.
#[tokio::test]
async fn an_item_begun_as_its_job_is_cancelled_ends_as_the_job_does() {
    begun_as_its_job_is_cancelled(true).await;
}

/// F591: the same where the write goes through: the item was ended with those
/// that waited, comes back all the same, and is counted once.
#[tokio::test]
async fn an_item_begun_as_its_job_is_cancelled_is_counted_once() {
    begun_as_its_job_is_cancelled(false).await;
}

async fn begun_as_its_job_is_cancelled(refused: bool) {
    let (recorder, counted) = kage_api::metrics::local().unwrap();
    let _recording = metrics::set_default_local_recorder(&recorder);
    let mut api = Api::start_with(1, 149, FAST, quick).await;
    let token = api.key(&[Scope::Jobs]).await;
    let work = api.work();
    persona_has_read(&api, &token).await;
    let batch = json!({
        "type": "batch", "urls": [Api::url("/visit/2")],
        "defaults": { "level": 1, "pacing": one_seat(60_000) },
    });
    let created = api.post(&token, "/v1/jobs", &batch).await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
    let job = created.json()["id"].as_str().unwrap().to_owned();
    let request = first_request(&api, &job).await;
    work.stop().await;
    put_off(&api, &job, 0, "domain_paused", -1.0).await;
    if refused {
        refuse_first(&api, "job_items").await;
    }

    // The item looks for a result, and so does the end of the job: both wait.
    let mut holder = PgConnection::connect(&api.lab.db.url).await.unwrap();
    sqlx::raw_sql("BEGIN; LOCK TABLE results IN ACCESS EXCLUSIVE MODE")
        .execute(&mut holder)
        .await
        .unwrap();
    let work = api.work();
    until_waiting_for_results(&mut holder, 1).await;
    let cancel = format!("/v1/jobs/{job}/cancel");
    let cancelled = api.post(&token, &cancel, &json!({})).await;
    assert_eq!(cancelled.status, StatusCode::OK, "{:?}", cancelled.json());
    until_waiting_for_results(&mut holder, 2).await;
    let ended_with_its_job = "INSERT INTO results
         SELECT (jsonb_populate_record(result, jsonb_build_object(
             'id', gen_random_uuid(), 'request_id', $1::uuid,
             'outcome', 'provider_error', 'reason', 'cancelled'))).*
         FROM results result LIMIT 1";
    sqlx::query(ended_with_its_job)
        .bind(&request)
        .execute(&mut holder)
        .await
        .unwrap();
    sqlx::raw_sql("COMMIT").execute(&mut holder).await.unwrap();

    if refused {
        let given_back = api.job_until(&token, &job, ended_or_given_back).await;
        assert_eq!(given_back["state"], "paused", "{given_back}");
        claimed_again(&api, &job).await;
    }
    let done = api.job_until(&token, &job, ended).await;
    assert_eq!(done["state"], "cancelled", "{done}");
    let items = api.job_items(&token, &job).await;
    assert_eq!(items[0]["state"], "cancelled", "{items:?}");
    work.stop().await;
    assert_eq!(counted_as(&counted.render(), "cancelled"), Some(1));
    api.shut_down().await;
}

/// Until so many statements wait for the locked table of results.
async fn until_waiting_for_results(holder: &mut PgConnection, count: i64) {
    for _ in 0..600 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks WHERE NOT granted AND relation = 'results'::regclass",
        )
        .fetch_one(&mut *holder)
        .await
        .unwrap();
        if waiting >= count {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("no {count} statements wait for the results");
}

#[tokio::test]
async fn an_item_of_a_batch_that_was_read_ends_by_its_result() {
    let batch = json!({
        "type": "batch", "urls": [Api::url("/read/1")], "defaults": { "level": 1 },
    });
    for by in [EndedBy::Cancel, EndedBy::Deadline, EndedBy::DisabledKey] {
        read_before_its_job_was_over(&batch, 200, "job_items", by).await;
    }
}

/// F393: a server error is `provider_error`, as the result of a request that
/// Kage ended is. It is the page's own all the same.
#[tokio::test]
async fn an_item_that_was_answered_with_a_server_error_ends_by_its_result() {
    let defaults = json!({ "level": 1, "max_retries": 0 });
    let batch = json!({ "type": "batch", "urls": [Api::url("/read/1")], "defaults": defaults });
    let crawl = json!({ "type": "crawl", "seeds": [Api::url("/read/1")], "defaults": defaults });
    for by in [EndedBy::Cancel, EndedBy::Deadline] {
        read_before_its_job_was_over(&batch, 503, "job_items", by).await;
        read_before_its_job_was_over(&crawl, 503, "crawl_frontier", by).await;
    }
    let flow = json!({
        "type": "flow", "level": 3,
        "actions": [
            { "action": "goto", "url": Api::url("/start") },
            { "action": "press", "key": "Enter" },
        ],
    });
    for by in [EndedBy::Cancel, EndedBy::Deadline] {
        let items = read_before_its_job_was_over(&flow, 503, "job_items", by).await;
        assert_eq!(items[2]["error"], "flow_step_failed", "{by:?} {items:?}");
    }
}

/// F393: so is the end of a page that led to an address its crawl denies,
/// though the attempt itself went well.
#[tokio::test]
async fn a_page_led_to_a_denied_address_ends_by_its_result() {
    let crawl = json!({
        "type": "crawl", "seeds": [Api::url("/read/1")], "deny": ["/closed/"],
        "defaults": { "level": 3 },
    });
    for by in [EndedBy::Cancel, EndedBy::Deadline] {
        let items = read_before_its_job_was_over(&crawl, 200, "crawl_frontier", by).await;
        assert_eq!(items[0]["error"], "redirect_denied", "{by:?} {items:?}");
    }
}

/// F393: a flow that cannot be run any more ends its request with why, and its
/// items cannot be written with it. They say it at the next claim, as does the
/// job.
#[tokio::test]
async fn a_flow_that_cannot_be_run_says_why_at_the_next_claim() {
    for cancelled in [false, true] {
        flow_that_cannot_be_run(cancelled).await;
    }
}

/// See above; `cancelled` before that claim, by when it could be run again. It
/// never ran, and ends as its job does.
async fn flow_that_cannot_be_run(cancelled: bool) {
    let mut api = Api::start_with(1, 149, FAST, quick).await;
    let token = api.key(&[Scope::Jobs]).await;
    let work = api.work();
    persona_has_read(&api, &token).await;
    let job = flow_that_waits(&api, &token).await;
    work.stop().await;
    let pool = api.lab.store().pool().clone();
    let spec: Value = sqlx::query_scalar("SELECT spec FROM jobs WHERE id = $1::uuid")
        .bind(&job)
        .fetch_one(&pool)
        .await
        .unwrap();
    let becomes = "UPDATE jobs SET spec = $2 WHERE id = $1::uuid";
    sqlx::query(becomes)
        .bind(&job)
        .bind(json!({ "type": "flow" }))
        .execute(&pool)
        .await
        .unwrap();
    refuse_first(&api, "job_items").await;
    left_by_its_server(&api, &job).await;
    let work = api.work();
    let given_back = api.job_until(&token, &job, ended_or_given_back).await;
    assert_eq!(given_back["state"], "paused", "{given_back}");
    let requests = requests_of(&api, &job).await;
    assert_eq!(requests[0].1.as_deref(), Some("validation_failed"));
    if cancelled {
        sqlx::query(becomes)
            .bind(&job)
            .bind(spec)
            .execute(&pool)
            .await
            .unwrap();
        let cancel = format!("/v1/jobs/{job}/cancel");
        let answer = api.post(&token, &cancel, &json!({})).await;
        assert_eq!(answer.status, StatusCode::OK, "{:?}", answer.json());
    } else {
        claimed_again(&api, &job).await;
    }
    let done = api.job_until(&token, &job, ended).await;
    let (state, said, error) = if cancelled {
        ("cancelled", "cancelled", Value::Null)
    } else {
        ("failed", "validation_failed", json!("validation_failed"))
    };
    assert_eq!((&done["state"], &done["error"]), (&json!(state), &error));
    for item in api.job_items(&token, &job).await {
        assert_eq!(item["state"], state, "{item}");
        assert_eq!(item["error"], said, "{item}");
    }
    work.stop().await;
    api.shut_down().await;
}

/// F393: what a site answers with an error is no page of the crawl, and its
/// item succeeds with its answer, whichever claim writes it.
#[tokio::test]
async fn an_error_page_of_a_crawl_ends_by_its_result_without_its_links() {
    let crawl = json!({
        "type": "crawl", "seeds": [Api::url("/read/1")], "defaults": { "level": 1 },
    });
    for (refused, by) in [
        ("crawl_frontier", EndedBy::Cancel),
        ("crawl_frontier", EndedBy::Deadline),
        ("crawl_frontier", EndedBy::ItsPages),
        ("job_items", EndedBy::ItsPages),
        ("job_items", EndedBy::Cancel),
    ] {
        read_before_its_job_was_over(&crawl, 404, refused, by).await;
    }
}

#[tokio::test]
async fn a_page_of_a_crawl_that_was_read_ends_by_its_result_with_its_links() {
    let crawl = json!({
        "type": "crawl", "seeds": [Api::url("/read/1")], "defaults": { "level": 1 },
    });
    for by in [EndedBy::Cancel, EndedBy::Deadline, EndedBy::DisabledKey] {
        read_before_its_job_was_over(&crawl, 200, "crawl_frontier", by).await;
    }
}

#[tokio::test]
async fn a_flow_that_ran_ends_by_its_result() {
    let flow = json!({
        "type": "flow", "level": 3,
        "actions": [
            { "action": "goto", "url": Api::url("/start") },
            { "action": "press", "key": "Enter" },
        ],
    });
    for by in [EndedBy::Cancel, EndedBy::Deadline, EndedBy::DisabledKey] {
        let items = read_before_its_job_was_over(&flow, 200, "job_items", by).await;
        for step in &items[..2] {
            assert_eq!(step["error"], "interrupted", "{by:?} {step}");
        }
    }
}

/// F393: a worker that lost the job stores the page's result while another
/// one ends the page's request for a cancel. The item ends by that result.
#[tokio::test]
async fn an_item_ends_by_the_result_that_is_stored_as_its_request_ends() {
    let mut api = Api::start_with(1, 149, FAST, quick).await;
    let token = api.key(&[Scope::Jobs]).await;
    let work = api.work();
    persona_has_read(&api, &token).await;
    let waits = json!({
        "type": "batch", "urls": [Api::url("/visit/2")],
        "defaults": { "level": 1, "pacing": one_seat(60_000) },
    });
    let waits = api.post(&token, "/v1/jobs", &waits).await.json();
    let job = waits["id"].as_str().unwrap().to_owned();
    let request = first_request(&api, &job).await;
    // The result of the page that was read, for this request too.
    let mut other = PgConnection::connect(&api.lab.db.url).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "BEGIN;
         INSERT INTO results SELECT (jsonb_populate_record(read, jsonb_build_object(
             'id', gen_random_uuid(), 'request_id', '{request}'))).* FROM results read LIMIT 1"
    )))
    .execute(&mut other)
    .await
    .unwrap();
    let cancel = format!("/v1/jobs/{job}/cancel");
    let cancelled = api.post(&token, &cancel, &json!({})).await;
    assert!(cancelled.status.is_success(), "{:?}", cancelled.json());
    let mut waited = false;
    for _ in 0..1000 {
        waited = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_locks
                            WHERE NOT granted AND locktype = 'transactionid')",
        )
        .fetch_one(&mut other)
        .await
        .unwrap();
        if waited {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(waited, "the request was not ended");
    sqlx::raw_sql("COMMIT").execute(&mut other).await.unwrap();
    let done = api.job_until(&token, &job, ended_or_given_back).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    let items = api.job_items(&token, &job).await;
    assert_eq!(items[0]["outcome"], "ok", "{items:?}");
    work.stop().await;
    api.shut_down().await;
}

/// F416: a write of one page is cut (`refused`) while the site of another is
/// answering. The other page is finished and recorded before the job is given
/// back, and its site is asked for it once.
async fn cut_while_another_page_is_read(kind: &str, refused: &str, cancelled: bool) {
    let mut api = Api::start_with(2, 149, FAST, quick).await;
    also_serves(&api, "shop.other.test");
    for (prefix, seconds) in [("/read", 0), ("/slow", 5)] {
        let link = format!("<a href=\"{prefix}/2\">more</a></body>");
        let linked = ResponseTemplate::new(200).set_body_raw(
            article(prefix).replace("</body>", &link),
            "text/html; charset=utf-8",
        );
        let answer = linked.set_delay(Duration::from_secs(seconds));
        pages(&api, prefix, answer).await;
    }
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let addresses = json!([Api::url("/read/1"), "http://shop.other.test/slow/1"]);
    let named = if kind == "crawl" { "seeds" } else { "urls" };
    let mut body = json!({ "type": kind, "defaults": { "level": 1 } });
    body[named] = addresses;
    refuse_first(&api, refused).await;
    // The first page stays under way, its result unwritten, until the other's
    // site was asked and the job is cancelled.
    let mut holder = PgConnection::connect(&api.lab.db.url).await.unwrap();
    sqlx::raw_sql("BEGIN; LOCK TABLE results IN SHARE MODE")
        .execute(&mut holder)
        .await
        .unwrap();
    let created = api.post(&token, "/v1/jobs", &body).await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
    let job = created.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();
    until_asked(&api, "/slow", 1).await;
    until_asked(&api, "/read", 1).await;
    if cancelled {
        let cancel = format!("/v1/jobs/{job}/cancel");
        let answer = api.post(&token, &cancel, &json!({})).await;
        assert_eq!(answer.status, StatusCode::OK, "{:?}", answer.json());
    }
    sqlx::raw_sql("ROLLBACK")
        .execute(&mut holder)
        .await
        .unwrap();

    let case = format!("{kind}, {refused}, cancelled: {cancelled}");
    let given_back = api.job_until(&token, &job, ended_or_given_back).await;
    assert_eq!(given_back["state"], "paused", "{case}: {given_back}");
    let items = api.job_items(&token, &job).await;
    assert_eq!(items[1]["state"], "succeeded", "{case}: {items:?}");
    claimed_again(&api, &job).await;
    let done = api.job_until(&token, &job, ended).await;
    let items = api.job_items(&token, &job).await;
    for item in &items {
        assert_eq!(item["state"], "succeeded", "{case}: {done} {item}");
        assert_eq!(item["crawl"].is_object(), kind == "crawl", "{case}: {item}");
    }
    // The crawl goes on to the link on each page, unless it was cancelled.
    let count = if kind == "crawl" && !cancelled { 2 } else { 1 };
    for prefix in ["/read", "/slow"] {
        let once: Vec<String> = (1..=count).map(|n| format!("{prefix}/{n}")).collect();
        assert_eq!(asked(&api, prefix).await, once, "{case}: {done}");
    }
    work.stop().await;
    api.shut_down().await;
}

#[tokio::test]
async fn a_cut_write_of_a_batch_does_not_cut_its_other_page() {
    cut_while_another_page_is_read("batch", "job_items", false).await;
}

#[tokio::test]
async fn a_cut_write_of_a_crawl_does_not_cut_its_other_page() {
    for refused in ["job_items", "crawl_frontier", "third_item"] {
        cut_while_another_page_is_read("crawl", refused, false).await;
    }
}

#[tokio::test]
async fn a_cut_write_as_a_crawl_ends_does_not_cut_its_other_page() {
    for refused in ["job_items", "crawl_frontier"] {
        cut_while_another_page_is_read("crawl", refused, true).await;
    }
}

/// F406: a job's end is held up in the database, and the job's row with it.
/// A cancel that is sent again meanwhile is answered at once, as is one of a
/// job that has ended; each is on the audit trail.
#[tokio::test]
async fn a_second_cancel_does_not_wait_for_the_end_of_the_job() {
    let mut api = Api::start_with(1, 149, FAST, quick).await;
    let token = api.key(&[Scope::Jobs]).await;
    let work = api.work();
    persona_has_read(&api, &token).await;
    let job = flow_that_waits(&api, &token).await;
    let mut holder = PgConnection::connect(&api.lab.db.url).await.unwrap();
    sqlx::raw_sql("BEGIN; LOCK TABLE results IN SHARE MODE")
        .execute(&mut holder)
        .await
        .unwrap();
    let cancel = format!("/v1/jobs/{job}/cancel");
    let first = api.post(&token, &cancel, &json!({})).await;
    assert_eq!(first.status, StatusCode::OK, "{:?}", first.json());
    let waits = "SELECT EXISTS (SELECT 1 FROM pg_locks
                 WHERE NOT granted AND relation = 'results'::regclass)";
    for tries in 0.. {
        assert!(tries < 1000, "nothing waited for `results`");
        let waiting: bool = sqlx::query_scalar(waits)
            .fetch_one(&mut holder)
            .await
            .unwrap();
        if waiting {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // The lock is let go of only below: an answer did not wait for it.
    let none = json!({});
    let second = api.post(&token, &cancel, &none);
    let second = tokio::time::timeout(Duration::from_secs(20), second)
        .await
        .expect("the second cancel waited for the job's end");
    assert_eq!(second.status, StatusCode::OK, "{:?}", second.json());
    assert_eq!(second.json()["cancel_requested"], true);
    assert_eq!(second.json()["finished_at"], Value::Null);
    sqlx::raw_sql("ROLLBACK")
        .execute(&mut holder)
        .await
        .unwrap();

    let done = api.job_until(&token, &job, ended).await;
    assert_eq!(done["state"], "cancelled", "{done}");
    let third = api.post(&token, &cancel, &json!({})).await;
    assert_eq!(third.status, StatusCode::OK, "{:?}", third.json());
    assert_eq!(third.json()["state"], "cancelled");
    let recorded: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_events WHERE action = 'job.cancel' AND target = $1",
    )
    .bind(&job)
    .fetch_one(api.lab.store().pool())
    .await
    .unwrap();
    assert_eq!(recorded, 3);
    work.stop().await;
    api.shut_down().await;
}

/// F406: a cancel, or a read of a job, of its items or of a result, that the
/// database cut is `503 unavailable` and changed nothing. Sent again it does
/// what it asks.
#[tokio::test]
async fn a_cancel_or_a_read_that_the_database_cut_may_be_sent_again() {
    let mut api = Api::start_with(1, 149, FAST, quick).await;
    let token = api.key(&[Scope::Jobs, Scope::Fetch]).await;
    let work = api.work();
    persona_has_read(&api, &token).await;
    let job = flow_that_waits(&api, &token).await;
    let request = requests_of(&api, &job).await[0].0.clone();
    work.stop().await;
    api.lab.limit_lock_waits().await;
    let mut holder = PgConnection::connect(&api.lab.db.url).await.unwrap();
    let cancel = format!("/v1/jobs/{job}/cancel");
    let unavailable = |answer: &Reply, what: &str| {
        assert_eq!(answer.status, StatusCode::SERVICE_UNAVAILABLE, "{what}");
        assert_eq!(answer.json()["code"], "unavailable", "{what}");
    };

    let hold = "SET lock_timeout = 0; BEGIN; SELECT 1 FROM jobs FOR UPDATE";
    sqlx::raw_sql(hold).execute(&mut holder).await.unwrap();
    let cut = api.post(&token, &cancel, &json!({})).await;
    unavailable(&cut, "cancel");
    // The row is held, and read all the same.
    let shown = api.get(&token, &format!("/v1/jobs/{job}")).await.json();
    assert_eq!(shown["cancel_requested"], false, "{shown}");

    let reads = [
        ("jobs", format!("/v1/jobs/{job}")),
        ("job_items", format!("/v1/jobs/{job}/items")),
        ("results", format!("/v1/results/{request}")),
    ];
    for (table, path) in &reads {
        let hold = format!("ROLLBACK; BEGIN; LOCK TABLE {table} IN ACCESS EXCLUSIVE MODE");
        sqlx::raw_sql(sqlx::AssertSqlSafe(hold))
            .execute(&mut holder)
            .await
            .unwrap();
        unavailable(&api.get(&token, path).await, path);
    }
    sqlx::raw_sql("ROLLBACK")
        .execute(&mut holder)
        .await
        .unwrap();
    for (_, path) in &reads {
        let read = api.get(&token, path).await;
        assert!(read.status.is_success(), "{path}: {:?}", read.json());
    }
    let cancelled = api.post(&token, &cancel, &json!({})).await;
    assert_eq!(cancelled.status, StatusCode::OK, "{:?}", cancelled.json());
    assert_eq!(cancelled.json()["cancel_requested"], true);
    api.shut_down().await;
}

/// How Postgres cuts a write that waits for a locked table (F365).
#[derive(Debug, Clone, Copy)]
enum Cut {
    /// The statement is ended, as at its limit (`57014`).
    Statement,
    /// Its wait for the lock is, as at a `lock_timeout` of the operator's
    /// (`55P03`).
    LockWait,
}

/// What ends a job while its item waits.
#[derive(Debug, Clone, Copy)]
enum Over {
    Cancelled,
    Expired,
}

/// F383 and F391 with F365: a job is over while its item waits, and the
/// write that ends the item's request is cut while it waits for `results`.
/// The job is given back, and its next claim ends both.
async fn cut_as_its_request_ends(body: &Value, over: Over, cut: Cut) {
    let mut api = Api::start_with(1, 149, FAST, quick).await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let work = api.work();
    persona_has_read(&api, &token).await;
    work.stop().await;
    if matches!(cut, Cut::LockWait) {
        api.lab.limit_lock_waits().await;
    }
    let mut holder = PgConnection::connect(&api.lab.db.url).await.unwrap();
    sqlx::raw_sql("SET lock_timeout = 0; BEGIN; LOCK TABLE results IN SHARE MODE")
        .execute(&mut holder)
        .await
        .unwrap();
    let created = api.post(&token, "/v1/jobs", body).await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
    let job = created.json()["id"].as_str().unwrap().to_owned();
    if matches!(over, Over::Expired) {
        due_in_five_seconds(&api, &job).await;
    }
    let work = api.work();
    let request = first_request(&api, &job).await;
    if matches!(over, Over::Cancelled) {
        let cancel = format!("/v1/jobs/{job}/cancel");
        let cancelled = api.post(&token, &cancel, &json!({})).await;
        assert!(cancelled.status.is_success(), "{:?}", cancelled.json());
    }
    if matches!(cut, Cut::Statement) {
        let mut ended = false;
        for _ in 0..1000 {
            ended = sqlx::query_scalar(
                "SELECT coalesce(bool_or(pg_cancel_backend(pid)), false)
                 FROM pg_locks WHERE NOT granted AND relation = 'results'::regclass",
            )
            .fetch_one(&mut holder)
            .await
            .unwrap();
            if ended {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(ended, "nothing waited for `results`");
    }

    let given_back = api.job_until(&token, &job, ended_or_given_back).await;
    assert_eq!(
        given_back["state"], "paused",
        "{over:?}, {cut:?}: {given_back}"
    );
    assert_eq!(reason_of(&api, &request).await, None);
    sqlx::raw_sql("ROLLBACK")
        .execute(&mut holder)
        .await
        .unwrap();
    claimed_again(&api, &job).await;
    let done = api.job_until(&token, &job, ended).await;
    let reason = reason_of(&api, &request).await.unwrap_or_default();
    match over {
        Over::Cancelled => {
            assert_eq!(done["state"], "cancelled", "{done}");
            assert_eq!(reason, "cancelled", "{done}");
        }
        Over::Expired => {
            assert_eq!(done["state"], "failed", "{done}");
            assert!(reason.starts_with("expired: "), "{reason} {done}");
        }
    }
    work.stop().await;
    api.shut_down().await;
}

/// [`cut_as_its_request_ends`] for a job that is cancelled and one that
/// expires, each cut both ways.
async fn is_given_back_when_cut(body: Value) {
    for over in [Over::Cancelled, Over::Expired] {
        for cut in [Cut::Statement, Cut::LockWait] {
            cut_as_its_request_ends(&body, over, cut).await;
        }
    }
}

#[tokio::test]
async fn a_flow_that_is_cut_as_it_ends_its_request_ends_at_the_next_claim() {
    is_given_back_when_cut(json!({
        "type": "flow", "level": 3, "pacing": one_seat(60_000),
        "actions": [{ "action": "goto", "url": Api::url("/visit/2") }],
    }))
    .await;
}

#[tokio::test]
async fn a_batch_that_is_cut_as_it_ends_a_request_ends_at_the_next_claim() {
    is_given_back_when_cut(json!({
        "type": "batch", "urls": [Api::url("/visit/2")],
        "defaults": { "level": 1, "pacing": one_seat(60_000) },
    }))
    .await;
}

#[tokio::test]
async fn a_crawl_that_is_cut_as_it_ends_a_request_ends_at_the_next_claim() {
    is_given_back_when_cut(json!({
        "type": "crawl", "seeds": [Api::url("/visit/2")],
        "defaults": { "level": 1, "pacing": one_seat(60_000) },
    }))
    .await;
}

/// Review of F268: a failure at a persona's proxy ends its visits of every
/// site, so that it asks a retry that waits for one of them again whatever
/// site the failure was on. The visitor of the first page's site fails at
/// its proxy on another site of the batch (whose scout the other persona
/// is, so that nobody else may read it); the retry goes to the other
/// persona at once instead of ten minutes later.
#[tokio::test]
async fn a_proxy_failure_on_another_site_asks_a_waiting_retry_again() {
    const OTHER: &str = "shop.other.test";
    let mut api = Api::start_with(2, 149, FAST, |config| {
        quick(config);
        config.scheduler.visit_idle = HumanDuration::new(Duration::from_mins(10));
    })
    .await;
    Mock::given(method("GET"))
        .and(path("/visit/1"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&api.lab.site)
        .await;
    pages(&api, "/visit", page("A page")).await;
    let elsewhere = format!("http://{OTHER}/open");
    api.lab.chromium.with(|sidecar| {
        sidecar.pages.insert(
            elsewhere.clone(),
            json!({
                "status": null,
                "error": {
                    "code": "proxy_failed",
                    "message": "net::ERR_PROXY_CONNECTION_FAILED",
                    "net_error": "ERR_PROXY_CONNECTION_FAILED",
                },
            }),
        );
    });
    let token = api.key(&[Scope::Jobs]).await;
    let work = api.work();
    let ask_for = async |items: Value| -> String {
        let batch = json!({
            "type": "batch",
            "items": items,
            "defaults": { "level": 1, "max_retries": 1, "pacing": one_seat(200) },
        });
        let created = api.post(&token, "/v1/jobs", &batch).await;
        assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
        created.json()["id"].as_str().unwrap().to_owned()
    };
    // Whoever reads the first page is the site's visitor from then on.
    let warm = ask_for(json!([{ "url": Api::url("/visit/0") }])).await;
    api.job_until(&token, &warm, ended).await;
    let warm = api.job_items(&token, &warm).await;
    let visitor = personas_of(&api, &warm[0]).await.remove(0);
    let other = api
        .lab
        .personas
        .iter()
        .find(|persona| persona.id.to_string() != visitor)
        .unwrap()
        .id;
    api.lab
        .backend
        .set_scout(&kage_crawl::site::of_host(OTHER), other, Timestamp::now())
        .await
        .unwrap();
    work.stop().await;

    // The other site's page comes two seconds later, when the retry waits.
    let job = ask_for(json!([
        { "url": Api::url("/visit/1") },
        { "url": elsewhere, "level": 3, "max_retries": 0 },
    ]))
    .await;
    let last = last_seq(&api, &job).await;
    put_off(&api, &job, last, "domain_paused", 2.0).await;
    let work = api.work();
    let done = api.job_until(&token, &job, ended).await;
    let items = api.job_items(&token, &job).await;
    assert_eq!(items[0]["state"], "succeeded", "{done} {items:?}");
    assert_eq!(items[1]["error"], "proxy_failed", "{items:?}");
    assert_eq!(personas_of(&api, &items[1]).await, vec![visitor.clone()]);
    let tried = personas_of(&api, &items[0]).await;
    assert_eq!(tried, [visitor, other.to_string()]);
    work.stop().await;
    api.shut_down().await;
}

/// Review of F268: a flow whose worker went away in the middle of a wait
/// has the reason in its items, and the job says it.
#[tokio::test]
async fn a_flow_taken_up_in_a_wait_says_what_it_waits_for() {
    let mut api = Api::start_with(1, 149, FAST, quick).await;
    let token = api.key(&[Scope::Jobs]).await;
    let flow = json!({
        "type": "flow", "level": 3,
        "actions": [{ "action": "goto", "url": Api::url("/start") }],
    });
    let created = api.post(&token, "/v1/jobs", &flow).await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
    let job = created.json()["id"].as_str().unwrap().to_owned();
    sqlx::query(
        "UPDATE job_items SET waits_for = 'no_persona', not_before = now() + interval '1 hour'
         WHERE job_id = $1::uuid",
    )
    .bind(&job)
    .execute(api.lab.store().pool())
    .await
    .unwrap();
    let work = api.work();
    let paused = api
        .job_until(&token, &job, |job| job["state"] == "paused")
        .await;
    assert_eq!(paused["paused"]["reason"], "no_persona", "{paused}");
    work.stop().await;
    api.shut_down().await;
}

/// F240 when the job changes hands: the worker that takes the job up again
/// finds a retry with a time to come back at the head of its site. It waits
/// by itself again: the site's other pages are read meanwhile, as they were
/// before the job changed hands, instead of the whole site waiting for the
/// retry's time. What it waits for was kept (F268), and the job says it.
#[tokio::test]
async fn a_retry_that_waits_for_the_visit_waits_by_itself_after_the_job_changed_hands() {
    let mut api = Api::start_with(2, 149, FAST, |config| {
        quick(config);
        config.scheduler.visit_idle = HumanDuration::new(Duration::from_mins(10));
    })
    .await;
    Mock::given(method("GET"))
        .and(path("/visit/1"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&api.lab.site)
        .await;
    pages(&api, "/visit", page("A page")).await;
    let token = api.key(&[Scope::Jobs]).await;
    let work = api.work();
    // The visitor's gap is three seconds: the second page waits for it
    // while the first one's retry waits for the visit to end.
    let batch = json!({
        "type": "batch",
        "urls": urls("/visit", 3),
        "defaults": { "level": 1, "max_retries": 1, "pacing": one_seat(3000) },
    });
    let created = api.post(&token, "/v1/jobs", &batch).await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
    let job = created.json()["id"].as_str().unwrap().to_owned();
    let mut waiting = false;
    for _ in 0..200 {
        let items = api.job_items(&token, &job).await;
        if items[0]["not_before"].is_string() {
            waiting = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(waiting, "the first page's retry did not wait");

    // The server stops, and another takes the job up. On a slow runner
    // the first server may have read both other pages before it stopped,
    // and given the job back itself: it says the same then.
    work.stop().await;
    let restarted = api.restarted_state();
    let work = Background::start(&restarted, Arc::new(DirectTransport::system()));
    let paused = api
        .job_until(&token, &job, |job| job["state"] == "paused")
        .await;
    assert_eq!(paused["paused"]["reason"], "no_persona", "{paused}");
    assert_eq!(paused["items"]["succeeded"], 2, "{paused}");
    let items = api.job_items(&token, &job).await;
    assert_eq!(items[0]["state"], "queued", "{items:?}");
    assert!(items[0]["not_before"].is_string(), "{items:?}");
    assert_eq!(asked(&api, "/visit/1").await.len(), 1);

    api.call(
        Method::POST,
        &format!("/v1/jobs/{job}/cancel"),
        Some(&token),
        None,
    )
    .await;
    api.job_until(&token, &job, ended).await;
    work.stop().await;
    api.shut_down().await;
}

#[tokio::test]
async fn a_cancel_reaches_a_carried_fetch_and_a_job_queued_behind_the_limit_at_once() {
    // F109 (sched-07): a fetch that waits for the visitor's gap past its
    // wall time is carried on as a job. With one seat on the domain it
    // waits for the one visitor (F106), not for another persona.
    let mut api = Api::start_with(2, 149, FAST, |config| {
        quick(config);
        config.scheduler.sync_wall_time = HumanDuration::new(Duration::from_millis(300));
        config.jobs.max_running = 1;
    })
    .await;
    pages(&api, "/carry", page("Carried")).await;
    let token = api.key(&[Scope::Fetch, Scope::Jobs]).await;
    let fetch = |number: u32| json!({ "url": Api::url(&format!("/carry/{number}")), "level": 1, "pacing": one_seat(60_000) });
    // The first page makes its persona the domain's one visitor. A slow
    // host may take longer than the 300 ms wall time for it, and then it
    // is carried on as a job too (a GitHub runner did, on #52): that is not
    // what this test is about, so either way it is read to its end before
    // the second is asked for.
    let first = api.post(&token, "/v1/fetch", &fetch(1)).await;
    if first.status == StatusCode::ACCEPTED {
        let job = first.json()["job_id"].as_str().unwrap().to_owned();
        let done = api.job_until(&token, &job, ended).await;
        assert_eq!(done["state"], "succeeded", "{done}");
    } else {
        assert_eq!(first.status, StatusCode::OK, "{:?}", first.json());
    }
    let carried = api.post(&token, "/v1/fetch", &fetch(2)).await;
    assert_eq!(carried.status, StatusCode::ACCEPTED, "{:?}", carried.json());
    let request = carried.json()["id"].as_str().unwrap().to_owned();
    let job = carried.json()["job_id"].as_str().unwrap().to_owned();

    // The cancel ends it at once: no worker slot is asked for, nothing
    // waits for the visitor's gap of a minute.
    let asked_at = std::time::Instant::now();
    let answer = api
        .call(
            Method::POST,
            &format!("/v1/jobs/{job}/cancel"),
            Some(&token),
            None,
        )
        .await;
    assert_eq!(answer.status, StatusCode::OK);
    let done = api.job_until(&token, &job, ended).await;
    assert!(asked_at.elapsed() < Duration::from_secs(10));
    assert_eq!(done["state"], "cancelled", "{done}");
    assert_eq!(done["items"]["cancelled"], 1);
    // Its request ended with it: 200 and what ended it, never 202.
    let result = api.get(&token, &format!("/v1/results/{request}")).await;
    assert_eq!(result.status, StatusCode::OK, "{:?}", result.json());
    assert_eq!(result.json()["state"], "finished");
    assert_eq!(result.json()["outcome"], "provider_error");
    assert_eq!(result.json()["reason"], "cancelled");
    assert_eq!(result.json()["attempts"], json!([]));
    assert_eq!(asked(&api, "/carry/").await, ["/carry/1"]);

    // jobs-07: one job runs (the limit is one); a second is queued behind
    // it. Its cancel does not wait for the first to end.
    pages(
        &api,
        "/long",
        page("Long").set_delay(Duration::from_millis(800)),
    )
    .await;
    pages(&api, "/queued", page("Queued")).await;
    let work = api.work();
    let long = api
        .post(
            &token,
            "/v1/jobs",
            &json!({ "type": "batch", "urls": urls("/long", 8), "defaults": { "level": 1 } }),
        )
        .await
        .json()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    api.job_until(&token, &long, |job| job["state"] == "running")
        .await;
    let queued = api
        .post(
            &token,
            "/v1/jobs",
            &json!({ "type": "batch", "urls": urls("/queued", 2), "defaults": { "level": 1 } }),
        )
        .await
        .json()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let waiting = api.get(&token, &format!("/v1/jobs/{queued}")).await.json();
    assert_eq!(waiting["state"], "queued", "{waiting}");
    api.call(
        Method::POST,
        &format!("/v1/jobs/{queued}/cancel"),
        Some(&token),
        None,
    )
    .await;
    let done = api.job_until(&token, &queued, ended).await;
    assert_eq!(done["state"], "cancelled", "{done}");
    assert_eq!(done["items"]["cancelled"], 2);
    // It never ran (F706).
    assert_eq!(done["started_at"], Value::Null, "{done}");
    assert!(done["finished_at"].is_string(), "{done}");
    let running = api.get(&token, &format!("/v1/jobs/{long}")).await.json();
    assert!(!ended(&running), "the first job ended first: {running}");
    assert_eq!(asked(&api, "/queued/").await.len(), 0);
    work.stop().await;
    api.shut_down().await;
}

#[tokio::test]
async fn a_request_whose_job_ended_without_it_is_answered_with_what_ended_it() {
    // F109 (jobs-03): an item that waits with a request (its site paused
    // after a block) when its job is cancelled. The request ends with the
    // item; `GET /v1/results` says so with a 200, not 202 for ever.
    let rules = "defaults: { pacing: fast, active_hours: ignore, \
                 breaker_threshold: 1, breaker_pause: 1h, retries: 2 }\ndomains: {}\n";
    let mut api = Api::start_with(2, 149, rules, quick).await;
    Mock::given(method("GET"))
        .and(path("/wall/1"))
        .respond_with(ResponseTemplate::new(403).set_body_raw(
            "<html><head><title>Attention Required! | Cloudflare</title></head>\
             <body><h1>Sorry, you have been blocked</h1>\
             <p>You are unable to access this site. Cloudflare Ray ID: 8f1</p></body></html>",
            "text/html; charset=utf-8",
        ))
        .mount(&api.lab.site)
        .await;
    pages(&api, "/wall", page("Behind")).await;
    let token = api.key(&[Scope::Fetch, Scope::Jobs]).await;
    let work = api.work();
    let id = api
        .post(
            &token,
            "/v1/jobs",
            &json!({ "type": "batch", "urls": urls("/wall", 2), "defaults": { "level": 1 } }),
        )
        .await
        .json()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let paused = api
        .job_until(&token, &id, |job| job["state"] == "paused")
        .await;
    assert_eq!(paused["paused"]["reason"], "domain_paused", "{paused}");
    let items = api.job_items(&token, &id).await;
    assert_eq!(items[0]["state"], "queued");
    let request = items[0]["request_id"].as_str().unwrap().to_owned();
    assert_eq!(
        api.get(&token, &format!("/v1/results/{request}"))
            .await
            .status,
        StatusCode::ACCEPTED
    );

    api.call(
        Method::POST,
        &format!("/v1/jobs/{id}/cancel"),
        Some(&token),
        None,
    )
    .await;
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "cancelled", "{done}");
    let result = api.get(&token, &format!("/v1/results/{request}")).await;
    assert_eq!(result.status, StatusCode::OK, "{:?}", result.json());
    assert_eq!(result.json()["outcome"], "provider_error");
    assert_eq!(result.json()["reason"], "cancelled");
    // The blocked attempt is the request's, as it was made.
    assert_eq!(result.json()["attempts"].as_array().unwrap().len(), 1);

    // A request whose item ended and that has no result (a server killed
    // between the two, or a request of a release before the fix) is
    // answered from its item all the same.
    sqlx::query("DELETE FROM results WHERE request_id = $1::uuid")
        .bind(&request)
        .execute(api.lab.store().pool())
        .await
        .unwrap();
    let result = api.get(&token, &format!("/v1/results/{request}")).await;
    assert_eq!(result.status, StatusCode::OK, "{:?}", result.json());
    assert_eq!(result.json()["state"], "finished");
    assert_eq!(result.json()["outcome"], "provider_error");
    assert_eq!(result.json()["reason"], "cancelled");
    assert_eq!(result.json()["id"], request);
    // F155: the job's list of items says the same of the item, where it
    // said null.
    let items = api.job_items(&token, &id).await;
    let listed = &items[0]["result"];
    assert_eq!(listed["outcome"], "provider_error", "{}", items[0]);
    assert_eq!(listed["reason"], "cancelled", "{}", items[0]);
    assert_eq!(listed["id"], result.json()["id"]);
    assert_eq!(listed["created_at"], result.json()["created_at"]);
    work.stop().await;
    api.shut_down().await;
}

#[tokio::test]
async fn a_carried_fetch_that_held_a_credential_and_lost_its_server_ends_interrupted() {
    carried_and_lost(true).await;
}

/// Review of #113's third round: a carried fetch whose request was written
/// after its job (its begin outlasted the wall time) is no job's in the
/// database. Its end is written under the lease all the same, and makes it
/// the job's; before, the write said the lease was lost, and the job was
/// claimed again for ever.
#[tokio::test]
async fn a_carried_fetch_whose_request_is_no_jobs_ends_interrupted() {
    carried_and_lost(false).await;
}

/// What a server that was killed while it carried a fetch on as a job leaves:
/// the request, the job in the hands of a worker that is gone, its item
/// `running`.
async fn left_by_a_carrier(
    store: &Store,
    key: ApiKeyId,
    level: Level,
    spec: Value,
) -> (JobId, RequestId) {
    let now = Timestamp::now();
    let request = RequestId::new();
    let job = JobId::new();
    store
        .requests()
        .insert(&RequestRecord {
            id: request,
            api_key_id: Some(key),
            job_id: None,
            session_id: None,
            url: spec["url"].as_str().unwrap().to_owned(),
            method: "GET".to_owned(),
            domain: SITE.to_owned(),
            level,
            spec: spec.clone(),
            created_at: now,
            finished_at: None,
            outcome: None,
        })
        .await
        .unwrap();
    let carried = Job {
        id: job,
        api_key_id: key,
        kind: JobKind::Batch,
        state: JobState::Running,
        spec: json!({ "type": "batch", "item_count": 1 }),
        idempotency_key: None,
        idempotency_hash: None,
        idempotency_until: None,
        origin: JobOrigin::SyncOverflow,
        webhook_url: None,
        webhook_secret: None,
        items_total: 1,
        items_succeeded: 0,
        items_failed: 0,
        items_cancelled: 0,
        lost_leases: 0,
        cancel_requested: false,
        error: None,
        deadline: Some(now + jiff::SignedDuration::from_hours(7 * 24)),
        paused_until: None,
        paused_reason: None,
        created_at: now,
        started_at: Some(now),
        finished_at: None,
    };
    let item = JobItem {
        id: JobItemId::new(),
        job_id: job,
        seq: 0,
        state: JobItemState::Running,
        input: spec,
        site: Some(SITE.to_owned()),
        request_id: Some(request),
        outcome: None,
        output: None,
        error: None,
        not_before: None,
        claims: 1,
        created_at: now,
        started_at: Some(now),
        finished_at: None,
    };
    // The lease of the killed server has run out.
    store
        .jobs()
        .create_leased(
            &carried,
            &[item],
            now,
            uuid::Uuid::now_v7(),
            now - jiff::SignedDuration::from_secs(1),
        )
        .await
        .unwrap();
    (job, request)
}

async fn carried_and_lost(adopted: bool) {
    // F109 (auth-03): a fetch at level 0 with the caller's cookie, carried
    // on as a job; its server was killed while the page was being read.
    // What is left is what such a server leaves: the request, the job in
    // the hands of a worker that is gone, its item `running`, and the
    // cookie never kept. The next worker cannot make the request again as
    // it was asked; the item ends `interrupted`, and so does the request:
    // `GET /v1/results` answers 200, never 202 for an hour.
    let mut api = Api::start_with(2, 149, FAST, quick).await;
    let (key, token) = api
        .key_with(&[Scope::Fetch, Scope::Jobs], common::ROOMY)
        .await;
    let store = api.lab.store();
    let spec = json!({
        "url": Api::url("/kept"), "level": 0, "headers": { "Cookie": "[redacted]" },
    });
    let (job, request) = left_by_a_carrier(store, key, Level::Plain, spec).await;
    // The job's creation made the request the job's; one written after it
    // is no job's. Here it is older than a request that is taken for lost
    // when nothing holds it (review of #113's fourth round).
    if !adopted {
        sqlx::query(
            "UPDATE requests SET job_id = NULL, created_at = created_at - interval '2 hours'
             WHERE id = $1",
        )
        .bind(request.as_uuid())
        .execute(store.pool())
        .await
        .unwrap();
    }
    let waiting = api.get(&token, &format!("/v1/results/{request}")).await;
    assert_eq!(waiting.status, StatusCode::ACCEPTED, "{:?}", waiting.json());
    assert_eq!(waiting.json()["job_id"], job.to_string());

    let work = api.work();
    let done = api.job_until(&token, &job.to_string(), ended).await;
    assert_eq!(done["state"], "failed", "{done}");
    let items = api.job_items(&token, &job.to_string()).await;
    assert_eq!(items[0]["state"], "failed");
    assert_eq!(items[0]["error"], "interrupted");
    let result = api.get(&token, &format!("/v1/results/{request}")).await;
    assert_eq!(result.status, StatusCode::OK, "{:?}", result.json());
    assert_eq!(result.json()["state"], "finished");
    assert_eq!(result.json()["outcome"], "provider_error");
    assert_eq!(result.json()["reason"], "interrupted");
    // Nothing was asked of the site without the cookie.
    assert_eq!(asked(&api, "/kept").await.len(), 0);
    let owner: Option<uuid::Uuid> = sqlx::query_scalar("SELECT job_id FROM requests WHERE id = $1")
        .bind(request.as_uuid())
        .fetch_one(store.pool())
        .await
        .unwrap();
    assert_eq!(owner, Some(job.as_uuid()));
    work.stop().await;
    api.shut_down().await;
}

/// A webhook URL whose host has an empty label is refused before the
/// operator's lists are read (F104, ssrf-04): here the operator listed it as
/// allowed and as a receiver of its own network, which skips the SSRF guard,
/// so the refusal is the empty label's own. A private receiver without one
/// is accepted on the same lists.
#[tokio::test]
async fn a_webhook_to_a_host_with_an_empty_label_is_refused_whatever_the_operator_listed() {
    let listed = vec![
        "http://hooks.kage.test..:8090".to_owned(),
        "http://hooks.kage.test:8090".to_owned(),
        // Set here past the load's check, which refuses it (guard-04).
        "http://hooks.kage.test:25".to_owned(),
    ];
    let mut api = Api::start_with(1, 149, BROWSER_FAST, move |config| {
        quick(config);
        config.webhooks.allowed_origins.clone_from(&listed);
        config.webhooks.private_origins = listed;
    })
    .await;
    let token = api.key(&[Scope::Jobs]).await;
    let batch = |hook: &str| {
        json!({
            "type": "batch",
            "urls": [Api::url("/a")],
            "defaults": { "level": 3 },
            "webhook": { "url": hook, "secret": "a secret of sixteen bytes or more" },
        })
    };

    let problem = api
        .post(
            &token,
            "/v1/jobs",
            &batch("http://hooks.kage.test..:8090/hooks"),
        )
        .await
        .problem(StatusCode::UNPROCESSABLE_ENTITY, "ssrf_denied");
    assert_eq!(problem["field"], "webhook.url", "{problem}");
    assert!(
        problem["detail"].as_str().unwrap().contains("empty label"),
        "{problem}"
    );
    assert_eq!(count(&api, "jobs").await, 0);

    // QA round four, guard-04: a private receiver on a port the browsers
    // refuse is refused too, however the port is spelt; being the
    // operator's own lifts the address check, not G3's port (it was
    // accepted and posted to port 25).
    for hook in [
        "http://hooks.kage.test:25/hooks",
        "http://hooks.kage.test:025/hooks",
    ] {
        let problem = api
            .post(&token, "/v1/jobs", &batch(hook))
            .await
            .problem(StatusCode::UNPROCESSABLE_ENTITY, "ssrf_denied");
        assert_eq!(problem["field"], "webhook.url", "{problem}");
        assert!(
            problem["detail"].as_str().unwrap().contains("port 25"),
            "{problem}"
        );
    }
    assert_eq!(count(&api, "jobs").await, 0);

    let reply = api
        .post(
            &token,
            "/v1/jobs",
            &batch("http://hooks.kage.test:8090/hooks"),
        )
        .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    api.shut_down().await;
}

/// One persona cools on the site for an hour, and nobody knows when the
/// other is ready again: a fetch waits for that one until its wall time ends
/// and is carried on, where one that nobody could read for in time is
/// refused at once (F285).
async fn one_cools_and_one_may_be_back(api: &Api) {
    let [cools, away] = api.lab.personas.as_slice() else {
        panic!("two personas");
    };
    sqlx::query(
        "INSERT INTO persona_domain_state (persona_id, domain, cooldown_until) \
         VALUES ($1, $2, now() + interval '1 hour') \
         ON CONFLICT (persona_id, domain) DO UPDATE SET cooldown_until = EXCLUDED.cooldown_until",
    )
    .bind(cools.id.as_uuid())
    .bind(SITE)
    .execute(api.lab.store().pool())
    .await
    .unwrap();
    sqlx::query(
        "UPDATE personas SET state = 'cooling', cooling_reason = 'selftest_failed' WHERE id = $1",
    )
    .bind(away.id.as_uuid())
    .execute(api.lab.store().pool())
    .await
    .unwrap();
}

#[tokio::test]
async fn a_carried_fetch_nobody_can_read_soon_says_paused_with_its_reason_and_moment() {
    // F130 (sched-08): no persona reads the site for an hour. A fetch
    // of it outlasts the wall time and is carried on as a job; its job
    // used to read `running`, `paused: null`, for as long as it waited.
    let mut api = Api::start_with(2, 149, FAST, |config| {
        quick(config);
        config.scheduler.sync_wall_time = HumanDuration::new(Duration::from_millis(300));
    })
    .await;
    pages(&api, "/cool", page("Cool")).await;
    one_cools_and_one_may_be_back(&api).await;
    let token = api.key(&[Scope::Fetch, Scope::Jobs]).await;
    let work = api.work();
    let reply = api
        .post(
            &token,
            "/v1/fetch",
            &json!({ "url": Api::url("/cool/1"), "level": 1 }),
        )
        .await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{:?}", reply.json());
    let job = reply.json()["job_id"].as_str().unwrap().to_owned();

    let paused = api
        .job_until(&token, &job, |job| job["state"] == "paused")
        .await;
    assert_eq!(paused["paused"]["reason"], "no_persona", "{paused}");
    let until: Timestamp = paused["paused"]["until"].as_str().unwrap().parse().unwrap();
    // The end of the cooldown, an hour on.
    let ahead = until - Timestamp::now();
    assert!(
        ahead > jiff::SignedDuration::from_mins(55) && ahead <= jiff::SignedDuration::from_mins(61),
        "{paused}"
    );
    assert_eq!(asked(&api, "/cool/").await, Vec::<String>::new());
    api.call(
        Method::POST,
        &format!("/v1/jobs/{job}/cancel"),
        Some(&token),
        None,
    )
    .await;
    let done = api.job_until(&token, &job, ended).await;
    assert_eq!(done["state"], "cancelled", "{done}");
    work.stop().await;
    api.shut_down().await;
}

/// L2 (the security review): one key may have `jobs.max_open_per_key` jobs
/// open and `jobs.max_queued_items_per_key` of their items waiting; past
/// either a job is refused `429 jobs_limited` and nothing of it is stored.
/// Another key has bounds of its own, and a job that ended counts no more.
/// A crawl counts its `max_pages` from its acceptance (the planner's review).
/// (No worker runs here: what is accepted stays queued.)
#[tokio::test]
async fn a_key_may_have_so_many_open_jobs_and_waiting_items() {
    let mut api = Api::start_with(1, 149, FAST, |config| {
        quick(config);
        config.jobs.max_items = 3;
        config.jobs.max_open_per_key = 2;
        config.jobs.max_queued_items_per_key = Some(4);
    })
    .await;
    let token = api.key(&[Scope::Jobs]).await;
    let other = api.key(&[Scope::Jobs]).await;
    let batch = |count: usize| json!({ "type": "batch", "urls": urls("/limit", count), "defaults": { "level": 3 } });

    let first = api.post(&token, "/v1/jobs", &batch(3)).await;
    assert_eq!(first.status, StatusCode::CREATED);
    let first = first.json()["id"].as_str().unwrap().to_owned();
    // Three waiting and two more would pass four.
    let refused = api
        .post(&token, "/v1/jobs", &batch(2))
        .await
        .problem(StatusCode::TOO_MANY_REQUESTS, "jobs_limited");
    assert_eq!(refused["queued_items"], json!(3));
    assert_eq!(refused["max_queued_items"], json!(4));
    assert!(refused["detail"].as_str().unwrap().contains("waiting"));
    let second = api.post(&token, "/v1/jobs", &batch(1)).await;
    assert_eq!(second.status, StatusCode::CREATED);
    // Two open: a third is refused, however small.
    let refused = api
        .post(&token, "/v1/jobs", &batch(1))
        .await
        .problem(StatusCode::TOO_MANY_REQUESTS, "jobs_limited");
    assert_eq!(refused["open_jobs"], json!(2));
    assert_eq!(refused["max_open_jobs"], json!(2));
    assert_eq!(count(&api, "jobs").await, 2);
    assert_eq!(count(&api, "job_items").await, 4);

    // Another key is not held by the first one's jobs.
    let elsewhere = api.post(&other, "/v1/jobs", &batch(3)).await;
    assert_eq!(elsewhere.status, StatusCode::CREATED);

    // A crawl has no items when it is accepted, but may ask for its
    // `max_pages`: they count from now on, so its key cannot queue past
    // the bound behind it.
    let crawler = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let crawl = json!({
        "type": "crawl", "seeds": [Api::url("/limit/crawl")], "max_pages": 3,
        "defaults": { "level": 1 },
    });
    let reply = api.post(&crawler, "/v1/jobs", &crawl).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    assert_eq!(reply.json()["items"]["total"], 0);
    let refused = api
        .post(&crawler, "/v1/jobs", &batch(2))
        .await
        .problem(StatusCode::TOO_MANY_REQUESTS, "jobs_limited");
    assert_eq!(refused["queued_items"], json!(3));
    assert_eq!(refused["open_jobs"], json!(1));
    let beside = api.post(&crawler, "/v1/jobs", &batch(1)).await;
    assert_eq!(beside.status, StatusCode::CREATED);
    // A crawl that would pass the bound is refused like any job.
    let late = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    assert_eq!(
        api.post(&late, "/v1/jobs", &batch(2)).await.status,
        StatusCode::CREATED
    );
    let refused = api
        .post(&late, "/v1/jobs", &crawl)
        .await
        .problem(StatusCode::TOO_MANY_REQUESTS, "jobs_limited");
    assert_eq!(refused["queued_items"], json!(2));

    // A job that ended counts no more, nor do its items.
    sqlx::query("UPDATE jobs SET state = 'cancelled', finished_at = now() WHERE id = $1::uuid")
        .bind(&first)
        .execute(api.lab.store().pool())
        .await
        .unwrap();
    sqlx::query("UPDATE job_items SET state = 'cancelled' WHERE job_id = $1::uuid")
        .bind(&first)
        .execute(api.lab.store().pool())
        .await
        .unwrap();
    let third = api.post(&token, "/v1/jobs", &batch(3)).await;
    assert_eq!(third.status, StatusCode::CREATED);
    assert_eq!(count(&api, "jobs").await, 7);
    api.shut_down().await;
}

/// QA round four, api-05: a fetch carried on as a job (`sync_overflow`) is
/// the fetch's, never refused by L2's bound, and so not counted toward it:
/// a key whose fetch was carried may still open the jobs it may have, and
/// its refusal counts only the jobs it asked for. (It counted them before,
/// though nothing held them to the bound: 6 open with a bound of 1.)
#[tokio::test]
async fn a_fetch_carried_on_as_a_job_is_no_job_of_the_keys_bound() {
    let mut api = Api::start_with(2, 149, FAST, |config| {
        quick(config);
        config.scheduler.sync_wall_time = HumanDuration::new(Duration::from_millis(300));
        config.jobs.max_open_per_key = 1;
    })
    .await;
    Mock::given(method("GET"))
        .and(path("/carried"))
        // Slow enough that the carried job is open while the key asks.
        .respond_with(page("Slow").set_delay(Duration::from_secs(5)))
        .mount(&api.lab.site)
        .await;
    let token = api.key(&[Scope::Fetch, Scope::Jobs]).await;
    let batch = json!({ "type": "batch", "urls": urls("/after", 1), "defaults": { "level": 3 } });

    let carried = api
        .post(
            &token,
            "/v1/fetch",
            &json!({ "url": Api::url("/carried"), "level": 1 }),
        )
        .await;
    assert_eq!(carried.status, StatusCode::ACCEPTED, "{:?}", carried.json());
    let job = carried.json()["job_id"].as_str().unwrap().to_owned();
    let seen = api.get(&token, &format!("/v1/jobs/{job}")).await.json();
    assert_eq!(seen["origin"], "sync_overflow");
    assert!(
        ["queued", "running"].contains(&seen["state"].as_str().unwrap()),
        "{seen}"
    );

    // The carried fetch holds no room: the key's one job is still there.
    let first = api.post(&token, "/v1/jobs", &batch).await;
    assert_eq!(first.status, StatusCode::CREATED, "{:?}", first.json());
    // And the refusal counts the job the key asked for, not the fetch.
    let refused = api
        .post(&token, "/v1/jobs", &batch)
        .await
        .problem(StatusCode::TOO_MANY_REQUESTS, "jobs_limited");
    assert_eq!(refused["open_jobs"], json!(1), "{refused}");
    api.shut_down().await;
}

/// The owner's decision on QA round four's api-05 (L2): a key may have
/// `jobs.max_open_carried_per_key` fetches carried on as jobs open; its
/// next fetch is refused `429 jobs_limited` when it is accepted, saying
/// what was counted, with `Retry-After`, and nothing of it is stored. A
/// carried fetch whose item waits is neither an open job of
/// `jobs.max_open_per_key` nor a waiting item of
/// `jobs.max_queued_items_per_key`; once it ended, the key may fetch again.
#[tokio::test]
async fn a_key_may_have_so_many_fetches_carried_on_as_jobs_open() {
    // The wall time is what a fetch waits for cooled personas before it is
    // carried on: long enough for a page the cache serves, which reads the
    // database alone, on a loaded runner (F259; it was 300 ms).
    let mut api = Api::start_with(2, 149, FAST, |config| {
        quick(config);
        config.scheduler.sync_wall_time = HumanDuration::new(Duration::from_secs(2));
        config.jobs.max_open_per_key = 1;
        config.jobs.max_open_carried_per_key = 1;
    })
    .await;
    pages(&api, "/held", page("Held")).await;
    let token = api.key(&[Scope::Fetch, Scope::Jobs]).await;
    // A page the response cache holds, read while the site is served. On a
    // loaded runner the read may outlast the short wall time and be carried
    // on (F259): then it fills the cache when its job ends, and the job is
    // over before the cap is counted.
    let cached = json!({ "url": Api::url("/held/9"), "level": 1, "cache_ttl_s": 600 });
    let filled = api.post(&token, "/v1/fetch", &cached).await;
    match filled.status {
        StatusCode::OK => {}
        StatusCode::ACCEPTED => {
            let job = filled.json()["job_id"].as_str().unwrap().to_owned();
            let done = api.job_until(&token, &job, ended).await;
            assert_eq!(done["state"], "succeeded", "{done}");
        }
        other => panic!("the cache was not filled: {other} {:?}", filled.json()),
    }
    // No persona reads the site for an hour: a fetch of it is
    // carried on at the wall time, and its job waits with its item queued.
    one_cools_and_one_may_be_back(&api).await;
    let work = api.work();
    let fetch = |path: &str| json!({ "url": Api::url(path), "level": 1 });

    let carried = api.post(&token, "/v1/fetch", &fetch("/held/1")).await;
    assert_eq!(carried.status, StatusCode::ACCEPTED, "{:?}", carried.json());
    let job = carried.json()["job_id"].as_str().unwrap().to_owned();
    let paused = api
        .job_until(&token, &job, |job| job["state"] == "paused")
        .await;
    assert_eq!(paused["origin"], "sync_overflow", "{paused}");
    let requests = count(&api, "requests").await;

    // One open: the next fetch is refused before anything of it is kept.
    let refused = api.post(&token, "/v1/fetch", &fetch("/held/2")).await;
    assert_eq!(refused.header("retry-after"), Some("60"));
    let refused = refused.problem(StatusCode::TOO_MANY_REQUESTS, "jobs_limited");
    assert_eq!(refused["open_carried"], json!(1), "{refused}");
    assert_eq!(refused["max_open_carried"], json!(1), "{refused}");
    assert_eq!(count(&api, "requests").await, requests);
    // A page the cache holds is never carried, and is answered at the cap.
    let hit = api.post(&token, "/v1/fetch", &cached).await;
    assert_eq!(hit.status, StatusCode::OK, "{:?}", hit.json());
    assert_eq!(hit.json()["cached"], true, "{:?}", hit.json());

    // Its waiting item is no waiting item of the key's jobs, and it is no
    // open job: the key's one job is accepted, and the next refused for
    // that one alone.
    let batch =
        json!({ "type": "batch", "urls": urls("/held/batch", 1), "defaults": { "level": 3 } });
    let first = api.post(&token, "/v1/jobs", &batch).await;
    assert_eq!(first.status, StatusCode::CREATED, "{:?}", first.json());
    // The worker takes the job's item up too before it finds every persona
    // cooling, and an item being worked is none that waits (F259): counted
    // once the job is put by, when its item and the carried one both wait.
    let first = first.json()["id"].as_str().unwrap().to_owned();
    api.job_until(&token, &first, |job| job["state"] == "paused")
        .await;
    let refused = api
        .post(&token, "/v1/jobs", &batch)
        .await
        .problem(StatusCode::TOO_MANY_REQUESTS, "jobs_limited");
    assert_eq!(refused["open_jobs"], json!(1), "{refused}");
    assert_eq!(refused["queued_items"], json!(1), "{refused}");

    // Once the carried fetch ended, the key may fetch again.
    api.call(
        Method::POST,
        &format!("/v1/jobs/{job}/cancel"),
        Some(&token),
        None,
    )
    .await;
    api.job_until(&token, &job, ended).await;
    let again = api.post(&token, "/v1/fetch", &fetch("/held/3")).await;
    assert_eq!(again.status, StatusCode::ACCEPTED, "{:?}", again.json());
    work.stop().await;
    api.shut_down().await;
}

/// The planner's review of L2: the same `Idempotency-Key` sent twice at once
/// by a key that may open one more job is one job and a replay. Both looked
/// the key up before either had made the job; the second waited for the
/// first under the lock and was refused `jobs_limited` (the first's job was
/// the key's last), where it is the replay it was before L2.
#[tokio::test]
async fn the_same_key_sent_twice_at_once_is_a_replay_not_a_job_past_the_limit() {
    let mut api = Api::start_with(1, 149, FAST, |config| {
        quick(config);
        config.jobs.max_open_per_key = 1;
    })
    .await;
    let token = api.key(&[Scope::Jobs]).await;
    let body = json!({ "type": "batch", "urls": urls("/twice", 2), "defaults": { "level": 3 } });
    let keyed = || {
        let mut request = request(Method::POST, "/v1/jobs", Some(&token), Some(&body));
        request
            .headers_mut()
            .insert("idempotency-key", "at-once".parse().unwrap());
        let router = api.router.clone();
        tokio::spawn(async move { ask(&router, request).await })
    };
    // The jobs table is held until both requests wait for it, so that both
    // look the key up before either has made its job.
    let mut held = api.lab.store().pool().begin().await.unwrap();
    sqlx::query("LOCK TABLE jobs IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *held)
        .await
        .unwrap();
    let (first, second) = (keyed(), keyed());
    let mut waiting = 0_i64;
    for _ in 0..400 {
        waiting = sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks l JOIN pg_class c ON c.oid = l.relation
             WHERE c.relname = 'jobs' AND NOT l.granted",
        )
        .fetch_one(api.lab.store().pool())
        .await
        .unwrap();
        if waiting >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        waiting >= 2,
        "both requests wait for the jobs table: {waiting}"
    );
    held.rollback().await.unwrap();
    let (first, second) = (first.await.unwrap(), second.await.unwrap());

    let mut statuses = [first.status, second.status];
    statuses.sort();
    assert_eq!(
        statuses,
        [StatusCode::OK, StatusCode::CREATED],
        "{:?} {:?}",
        first.json(),
        second.json()
    );
    assert_eq!(first.json()["id"], second.json()["id"]);
    let replay = if first.status == StatusCode::OK {
        &first
    } else {
        &second
    };
    assert_eq!(replay.header("idempotency-replayed"), Some("true"));
    assert_eq!(count(&api, "jobs").await, 1);
    // A new key past the limit is still refused.
    let mut request = request(Method::POST, "/v1/jobs", Some(&token), Some(&body));
    request
        .headers_mut()
        .insert("idempotency-key", "another".parse().unwrap());
    api.send(request)
        .await
        .problem(StatusCode::TOO_MANY_REQUESTS, "jobs_limited");
    api.shut_down().await;
}

/// QA round three's flows-03: a client that hangs up right at the wall
/// time, while its fetch is being carried on as a job, leaves the fetch
/// one thing: the caller's, ended by the hang-up (F128), or one job's,
/// asked of the site once and ended once. Never a job half written, whose
/// worker begins the same request again when its lease runs out, and never
/// a request that nobody ends.
#[tokio::test]
async fn a_client_that_hangs_up_at_the_wall_time_leaves_its_fetch_whole() {
    let rules = "defaults: { pacing: fast, active_hours: ignore }\ndomains: {}\n";
    let mut api = Api::start_with(3, 149, rules, |config| {
        quick(config);
        config.scheduler.sync_wall_time = HumanDuration::new(Duration::from_millis(300));
    })
    .await;
    let token = api.key(&[Scope::Fetch, Scope::Jobs]).await;
    pages(
        &api,
        "/hang",
        page("Hang").set_delay(Duration::from_millis(600)),
    )
    .await;
    let work = api.work();

    // Hang-ups on both sides of the wall time and right at it, where the
    // job is being written.
    for number in 0..24_u64 {
        let patience = Duration::from_millis(286 + number * 2);
        let reply = tokio::time::timeout(
            patience,
            api.post(
                &token,
                "/v1/fetch",
                &json!({ "url": Api::url(&format!("/hang/{number}")), "level": 1, "max_retries": 0 }),
            ),
        )
        .await;
        if let Ok(reply) = reply {
            assert_eq!(reply.status, StatusCode::ACCEPTED, "{:?}", reply.json());
        }
    }

    // Every request ends, and then the lease of a job half written would
    // have run out and its worker begun the request again.
    let pool = api.lab.store().pool().clone();
    let open = || async {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM requests WHERE finished_at IS NULL")
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    for _ in 0..400 {
        if open().await == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(open().await, 0, "a request was left without an end");
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(open().await, 0);

    // Each page was asked for once at most, and every job the hang-ups
    // left is the one that carried its request on, and ended with it.
    let seen = asked(&api, "/hang/").await;
    for number in 0..24 {
        let path = format!("/hang/{number}");
        let times = seen.iter().filter(|seen| **seen == path).count();
        assert!(times <= 1, "{path} was asked for {times} times");
    }
    let jobs: Vec<(String, String)> = sqlx::query_as(
        "SELECT state::text, origin::text FROM jobs WHERE state::text NOT IN ('succeeded')",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(jobs, Vec::<(String, String)>::new());
    let unadopted: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM job_items i JOIN requests r ON r.id = i.request_id \
         WHERE r.job_id IS DISTINCT FROM i.job_id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(unadopted, 0);
    work.stop().await;
    api.shut_down().await;
}

/// A batch or a crawl of two sites, a page of each, while `table` is taken
/// from its writers for longer than a statement may run (F365): the first
/// page is answered once it is taken, the second comes seconds later. Both
/// are asked for once, and nothing of them is missing.
async fn pages_read_while_locked(table: &str, order: fn(&[String]) -> Value) {
    const OTHER: &str = "shop.other.test";
    let mut api = Api::start_with(2, 149, FAST, |config| {
        quick(config);
        // Longer than the lock is held: the job stays its worker's.
        config.jobs.lease = HumanDuration::from_secs(60);
    })
    .await;
    for proxy in &api.lab.proxies {
        proxy.route(&format!("{OTHER}:80"), *api.lab.site.address());
    }
    let (hold, answer) = hold_back();
    let hold = std::sync::Mutex::new(Some(hold));
    Mock::given(method("GET"))
        .and(path("/locked/1"))
        .respond_with(move |_: &wiremock::Request| {
            let first = hold.lock().unwrap().take();
            if let Some(hold) = first {
                hold();
            }
            page("One")
        })
        .mount(&api.lab.site)
        .await;
    Mock::given(method("GET"))
        .and(path("/locked/2"))
        .respond_with(page("Two").set_delay(Duration::from_secs(5)))
        .mount(&api.lab.site)
        .await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl, Scope::Fetch]).await;
    api.lab.limit_statements().await;
    let work = api.work();
    let urls = [Api::url("/locked/1"), format!("http://{OTHER}/locked/2")];
    let reply = api.post(&token, "/v1/jobs", &order(&urls)).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    // Both pages have left: what comes before an ask waits for nobody.
    for tries in 0.. {
        assert!(tries < 1000, "the two pages never left");
        let left: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM persona_domain_state WHERE last_request_at IS NOT NULL",
        )
        .fetch_one(api.lab.db.store.pool())
        .await
        .unwrap();
        if left == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    api.lock_through_answer(answer, table).await;

    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    let mut read = asked(&api, "/locked").await;
    read.sort();
    assert_eq!(read, ["/locked/1", "/locked/2"], "each is asked for once");
    let items = api.job_items(&token, &id).await;
    assert_eq!(items.len(), 2);
    for item in &items {
        assert_eq!(item["state"], "succeeded", "{item}");
        assert_eq!(personas_of(&api, item).await.len(), 1, "one attempt");
        let result = item["request_id"].as_str().unwrap();
        let result = api.get(&token, &format!("/v1/results/{result}")).await;
        assert_eq!(result.status, StatusCode::OK, "{:?}", result.json());
        let result = result.json();
        assert_eq!(result["outcome"], "ok", "{result}");
        let kept = result["raw_body"].as_str().unwrap_or_default();
        assert!(kept.contains("The council met"), "{result}");
    }
    work.stop().await;
    api.shut_down().await;
}

fn batch_of(urls: &[String]) -> Value {
    json!({ "type": "batch", "urls": urls, "defaults": { "level": 1, "include": ["raw"] } })
}

fn crawl_of(urls: &[String]) -> Value {
    json!({ "type": "crawl", "seeds": urls, "max_depth": 0,
            "defaults": { "level": 1, "include": ["raw"] } })
}

#[tokio::test]
async fn a_page_waits_out_a_lock_on_attempts_and_is_asked_for_once() {
    pages_read_while_locked("attempts", batch_of).await;
}

#[tokio::test]
async fn a_page_waits_out_a_lock_on_what_its_persona_did_and_is_asked_for_once() {
    pages_read_while_locked("persona_domain_state", batch_of).await;
}

#[tokio::test]
async fn a_page_waits_out_a_lock_on_requests_and_is_asked_for_once() {
    pages_read_while_locked("requests", batch_of).await;
}

#[tokio::test]
async fn a_page_waits_out_a_lock_on_results_and_is_asked_for_once() {
    pages_read_while_locked("results", batch_of).await;
}

#[tokio::test]
async fn a_page_waits_out_a_lock_on_artifacts_and_keeps_its_body() {
    pages_read_while_locked("artifacts", batch_of).await;
}

#[tokio::test]
async fn the_pages_of_a_batch_wait_out_a_lock_on_jobs_and_are_asked_for_once() {
    pages_read_while_locked("jobs", batch_of).await;
}

#[tokio::test]
async fn the_pages_of_a_crawl_wait_out_a_lock_on_its_frontier_and_are_asked_for_once() {
    pages_read_while_locked("crawl_frontier", crawl_of).await;
}

/// A flow that is over while `jobs` is taken from its writers for longer
/// than a statement may run (F365) runs once, and each step says what it
/// did: cut, its steps were `interrupted` though its result was stored.
#[tokio::test]
async fn the_steps_of_a_flow_wait_out_a_lock_on_jobs_and_say_what_they_did() {
    let mut api = Api::start_with(2, 149, BROWSER_FAST, |config| {
        quick(config);
        config.jobs.lease = HumanDuration::from_secs(60);
    })
    .await;
    let token = api.key(&[Scope::Jobs, Scope::Fetch]).await;
    api.lab.limit_statements().await;
    let (hold, answer) = hold_back();
    api.lab
        .chromium
        .with(|sidecar| sidecar.on_flow = Some(OnFlow(Box::new(hold))));
    let flow = json!({
        "type": "flow",
        "level": 3,
        "actions": [
            { "action": "goto", "url": Api::url("/start") },
            { "action": "extract", "include": ["dom"] },
            { "action": "press", "key": "Enter" },
        ],
        "include": ["dom"],
    });
    let work = api.work();
    let reply = api.post(&token, "/v1/jobs", &flow).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    api.lock_through_answer(answer, "jobs").await;

    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(api.lab.chromium.with(|sidecar| sidecar.flows.len()), 1);
    let items = api.job_items(&token, &id).await;
    assert_eq!(items.len(), 4);
    for item in &items {
        assert_eq!(item["state"], "succeeded", "{item}");
    }
    assert_eq!(items[1]["result"]["outcome"], "ok", "{}", items[1]);
    work.stop().await;
    api.shut_down().await;
}

/// The breaker's counts and the request of a page a flow captured are
/// written of an answer as well: under the longer limit (F365), which a
/// trigger looks at here.
#[tokio::test]
async fn what_the_scheduler_writes_of_an_answer_has_the_longer_limit() {
    let mut api = Api::start_with(1, 149, FAST, quick).await;
    api.lab.limit_statements().await;
    sqlx::raw_sql(
        "CREATE FUNCTION patient() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
             IF current_setting('statement_timeout') <> '10min' THEN
                 RAISE EXCEPTION 'written under %', current_setting('statement_timeout');
             END IF; RETURN NULL; END $$;
         CREATE TRIGGER patient BEFORE INSERT OR UPDATE ON domain_breakers
             EXECUTE FUNCTION patient();
         CREATE TRIGGER patient BEFORE INSERT OR UPDATE ON requests
             EXECUTE FUNCTION patient();",
    )
    .execute(api.lab.db.store.pool())
    .await
    .unwrap();
    let backend = &api.lab.backend;
    let rules = BreakerRules {
        threshold: 5,
        pause: Duration::from_mins(1),
        max_pause: Duration::from_hours(1),
        trial_timeout: Duration::from_mins(1),
    };
    let at = Timestamp::now();
    backend.breaker_block(SITE, &rules, at).await.unwrap();
    backend.breaker_success(SITE, at).await.unwrap();
    backend.breaker_release(SITE, at, at).await.unwrap();
    let request = RequestRecord {
        id: RequestId::new(),
        api_key_id: None,
        job_id: None,
        session_id: None,
        url: Api::url("/captured"),
        method: "GET".to_owned(),
        domain: SITE.to_owned(),
        level: Level::Human,
        spec: json!({}),
        created_at: at,
        finished_at: None,
        outcome: None,
    };
    backend.save_answered(&request, None).await.unwrap();
    // One that comes before its site is asked is told sooner.
    let next = RequestRecord {
        id: RequestId::new(),
        ..request
    };
    assert!(backend.save_request(&next, None).await.is_err());
    api.shut_down().await;
}

/// A batch of one page that is under way: its answer waits for the test. The
/// job, the key's token, and the test's side of the answer.
async fn page_under_way(api: &Api) -> (String, String, Held) {
    under_way(api, &batch_of(&[Api::url("/held/1")])).await
}

/// The same for a job whose first page is `/held/1`.
async fn under_way(api: &Api, order: &Value) -> (String, String, Held) {
    let (hold, mut answer) = hold_back();
    let hold = std::sync::Mutex::new(Some(hold));
    Mock::given(method("GET"))
        .and(path("/held/1"))
        .respond_with(move |_: &wiremock::Request| {
            let first = hold.lock().unwrap().take();
            if let Some(hold) = first {
                hold();
            }
            page("One")
        })
        .mount(&api.lab.site)
        .await;
    let token = api.key(&[Scope::Jobs, Scope::Fetch, Scope::Crawl]).await;
    let reply = api.post(&token, "/v1/jobs", order).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    answer.asked().await;
    (id, token, answer)
}

/// The claim a job is held under.
async fn claim_of(api: &Api, job: &str) -> Option<uuid::Uuid> {
    sqlx::query_scalar("SELECT worker FROM jobs WHERE id = $1")
        .bind(job.parse::<uuid::Uuid>().unwrap())
        .fetch_one(api.lab.db.store.pool())
        .await
        .unwrap()
}

/// The page under way is let go: its job ends by it, and it was asked for
/// once.
async fn read_once(api: &Api, token: &str, id: &str, answer: Held) {
    answer.go();
    let done = api.job_until(token, id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(asked(api, "/held").await, ["/held/1"]);
    let items = api.job_items(token, id).await;
    assert_eq!(personas_of(api, &items[0]).await.len(), 1, "one attempt");
}

/// F407: a job whose lease ran out while its server works it is claimed by
/// neither of the server's own claims, as another job of it is.
#[tokio::test]
async fn a_server_claims_no_job_it_works() {
    // With a place free any job is claimed, without one those that are over.
    for places in [2, 1] {
        let mut api = Api::start_with(2, 149, FAST, |config| {
            quick(config);
            config.jobs.max_running = places;
            // No renewal comes in between.
            config.jobs.lease = HumanDuration::from_secs(600);
        })
        .await;
        pages(&api, "/next", page("Next")).await;
        let work = api.work();
        let (id, token, answer) = page_under_way(&api).await;
        let claim = claim_of(&api, &id).await;
        assert!(claim.is_some());
        sqlx::query(
            "UPDATE jobs SET lease_until = now() - interval '1 hour',
                             deadline = CASE WHEN $1 THEN now() - interval '1 hour'
                                             ELSE deadline END",
        )
        .bind(places == 1)
        .execute(api.lab.db.store.pool())
        .await
        .unwrap();

        // Whichever claim takes the next job finds this one before it. The
        // site answers nobody meanwhile: the next one only has to be begun.
        let next = batch_of(&[Api::url("/next/1")]);
        let reply = api.post(&token, "/v1/jobs", &next).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
        let next = reply.json()["id"].as_str().unwrap().to_owned();
        if places == 1 {
            let cancel = format!("/v1/jobs/{next}/cancel");
            api.post(&token, &cancel, &json!({})).await;
        }
        // A cancelled one is claimed to be ended and never begins (F706).
        let claimed = |job: &Value| ended(job) || !job["started_at"].is_null();
        api.job_until(&token, &next, claimed).await;
        assert_eq!(claim_of(&api, &id).await, claim, "{places} places");
        let lapsed: bool =
            sqlx::query_scalar("SELECT lease_until < now() FROM jobs ORDER BY created_at LIMIT 1")
                .fetch_one(api.lab.db.store.pool())
                .await
                .unwrap();
        assert!(lapsed, "a renewal came in between");

        read_once(&api, &token, &id, answer).await;
        work.stop().await;
        api.shut_down().await;
    }
}

/// F407: `jobs` is locked for longer than a lease. The renewals are cut one
/// after the other and the lease runs out (F408); a claim that began after
/// that waits for the lock and is let through before the next renewal: no
/// second worker takes the job, and its own goes on with it.
#[tokio::test]
async fn a_lock_on_jobs_longer_than_the_lease_gives_no_job_to_a_second_worker() {
    let mut api = Api::start_with(2, 149, FAST, |config| {
        quick(config);
        config.jobs.lease = HumanDuration::from_secs(1);
    })
    .await;
    api.lab.limit_statements().await;
    pages(&api, "/next", page("Next")).await;
    // Past the lock on the table a renewal waits for the test, and is cut
    // there: which of the two is first is not left to chance.
    sqlx::raw_sql(
        "CREATE FUNCTION second() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
             IF current_query() LIKE 'UPDATE jobs SET lease_until%' THEN
                 PERFORM pg_advisory_xact_lock_shared(407);
             END IF; RETURN NULL; END $$;
         CREATE TRIGGER second BEFORE UPDATE ON jobs EXECUTE FUNCTION second();",
    )
    .execute(api.lab.db.store.pool())
    .await
    .unwrap();
    let work = api.work();
    let (id, token, answer) = page_under_way(&api).await;
    let claim = claim_of(&api, &id).await;
    assert!(claim.is_some());

    let mut holder = PgConnection::connect(&api.lab.db.url).await.unwrap();
    sqlx::raw_sql(
        "SET statement_timeout = 0; SELECT pg_advisory_lock(407);
         BEGIN; LOCK TABLE jobs IN SHARE MODE",
    )
    .execute(&mut holder)
    .await
    .unwrap();
    let mut late = false;
    for _ in 0..1000 {
        // Within a transaction the sessions are looked at once otherwise.
        sqlx::raw_sql("SELECT pg_stat_clear_snapshot()")
            .execute(&mut holder)
            .await
            .unwrap();
        // No renewal came through since the lock was taken, twice a lease ago.
        late = sqlx::query_scalar(
            "SELECT count(*) FILTER (
                    WHERE query LIKE '%turn AS (%'
                      AND query_start > now() + interval '2 s') > 0
             FROM pg_locks JOIN pg_stat_activity USING (pid)
             WHERE NOT granted AND relation = 'jobs'::regclass",
        )
        .fetch_one(&mut holder)
        .await
        .unwrap();
        if late {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    sqlx::raw_sql("ROLLBACK")
        .execute(&mut holder)
        .await
        .unwrap();
    assert!(late, "no late claim waited for `jobs`");

    // The claims go on, and one that takes the next job finds this one first.
    let next = batch_of(&[Api::url("/next/1")]);
    let reply = api.post(&token, "/v1/jobs", &next).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let next = reply.json()["id"].as_str().unwrap().to_owned();
    api.job_until(&token, &next, |job| !job["started_at"].is_null())
        .await;
    assert_eq!(claim_of(&api, &id).await, claim);

    // The renewals too: the job is still its worker's.
    sqlx::raw_sql("SELECT pg_advisory_unlock(407)")
        .execute(&mut holder)
        .await
        .unwrap();
    read_once(&api, &token, &id, answer).await;
    work.stop().await;
    api.shut_down().await;
}

/// F504: a server that stops while a renewal of the job's lease is with the
/// database cuts the page under way, and does not ask for it again itself:
/// the item waits for the next worker, with the one attempt.
#[tokio::test]
async fn a_server_that_stops_does_not_ask_again_for_the_page_it_cut() {
    let mut api = Api::start_with(2, 149, FAST, |config| {
        quick(config);
        config.jobs.wind_down = HumanDuration::new(Duration::ZERO);
    })
    .await;
    Mock::given(method("GET"))
        .and(path("/cut/1"))
        .respond_with(page("Late").set_delay(Duration::from_mins(1)))
        .up_to_n_times(1)
        .mount(&api.lab.site)
        .await;
    pages(&api, "/cut", page("One")).await;
    let token = api.key(&[Scope::Jobs, Scope::Fetch]).await;
    let order = json!({
        "type": "batch", "urls": [Api::url("/cut/1")], "defaults": { "level": 0 },
    });
    let reply = api.post(&token, "/v1/jobs", &order).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();
    for _ in 0..600 {
        if !asked(&api, "/cut").await.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    api.hold_renewals().await;
    work.stop().await;
    assert_eq!(asked(&api, "/cut").await, ["/cut/1"]);
    assert_eq!(claim_of(&api, &id).await, None);
    assert_eq!(count(&api, "attempts").await, 1);
    let items = api.job_items(&token, &id).await;
    assert_eq!(items[0]["state"], "queued", "{items:?}");
    api.shut_down().await;
}

/// F504: the server stops while a claim of its worker waits for the database.
/// The runners hear of it all the same: the page under way is finished, and
/// the next of the job is not asked for.
#[tokio::test]
async fn a_runner_hears_the_stop_while_a_claim_waits() {
    let mut api = Api::start_with(2, 149, FAST, quick).await;
    pages(&api, "/after", page("Two")).await;
    let order = json!({
        "type": "batch", "urls": [Api::url("/held/1"), Api::url("/after/1")],
        "defaults": { "level": 0 },
    });
    let work = api.work();
    let (id, token, answer) = under_way(&api, &order).await;
    api.hold("%turn AS (%").await;
    let stopping = tokio::spawn(work.stop());
    // Both ran as far as they could once the database has answered.
    assert!(claim_of(&api, &id).await.is_some());
    answer.go();
    for _ in 0..600 {
        if claim_of(&api, &id).await.is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(asked(&api, "/after").await, [""; 0]);
    assert_eq!(claim_of(&api, &id).await, None);
    let items = api.job_items(&token, &id).await;
    assert_eq!(items[0]["state"], "succeeded", "{items:?}");
    assert_eq!(items[1]["state"], "queued", "{items:?}");
    api.fail_held().await;
    stopping.await.unwrap();
    api.shut_down().await;
}

/// F504: a runner that sleeps while its site waits gives its job back when the
/// server stops, though a renewal of the lease is with the database: no worker
/// is counted as lost.
#[tokio::test]
async fn a_runner_that_sleeps_gives_its_job_back_when_the_server_stops() {
    let [_, _, flow] = paced_jobs();
    for order in [batch_of(&[Api::url("/later/1")]), flow] {
        let mut api = Api::start_with(1, 149, FAST, quick).await;
        let token = api.key(&[Scope::Jobs, Scope::Fetch]).await;
        let reply = api.post(&token, "/v1/jobs", &order).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
        let id = reply.json()["id"].as_str().unwrap().to_owned();
        put_off(&api, &id, 0, "domain_paused", 25.0).await;
        let work = api.work();
        api.job_until(&token, &id, |job| !job["started_at"].is_null())
            .await;
        api.hold_renewals().await;
        work.stop().await;
        assert_eq!(claim_of(&api, &id).await, None, "{order}");
        api.shut_down().await;
    }
}

/// F504: a worker that is told to stop claims nothing more, whatever else
/// happened by then.
#[tokio::test]
async fn a_worker_that_is_told_to_stop_claims_no_job() {
    let mut api = Api::start_with(1, 149, FAST, quick).await;
    let token = api.key(&[Scope::Jobs, Scope::Fetch]).await;
    let order = batch_of(&[Api::url("/never/1")]);
    let reply = api.post(&token, "/v1/jobs", &order).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    kage_api::run_worker(api.state.clone(), std::future::ready(())).await;
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let job = api.get(&token, &format!("/v1/jobs/{id}")).await.json();
    assert_eq!(job["state"], "queued", "{job}");
    assert_eq!(job["started_at"], Value::Null, "{job}");
    api.shut_down().await;
}

/// Panics in whoever counts `at` of the site `of`, or of any, `left` times.
struct Panics {
    at: &'static str,
    of: Option<&'static str>,
    left: std::sync::atomic::AtomicUsize,
}

impl Panics {
    /// Once, in the runner that counts the first item that ended.
    fn at_an_item() -> Self {
        Self {
            at: "kage_job_items_total",
            of: None,
            left: 1.into(),
        }
    }

    /// How often it may panic yet.
    fn left(&self) -> usize {
        self.left.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl metrics::Recorder for Panics {
    fn describe_counter(
        &self,
        _: metrics::KeyName,
        _: Option<metrics::Unit>,
        _: metrics::SharedString,
    ) {
    }
    fn describe_gauge(
        &self,
        _: metrics::KeyName,
        _: Option<metrics::Unit>,
        _: metrics::SharedString,
    ) {
    }
    fn describe_histogram(
        &self,
        _: metrics::KeyName,
        _: Option<metrics::Unit>,
        _: metrics::SharedString,
    ) {
    }
    fn register_counter(&self, key: &metrics::Key, _: &metrics::Metadata<'_>) -> metrics::Counter {
        let counted = self
            .of
            .is_none_or(|site| key.labels().any(|label| label.value() == site));
        if key.name() == self.at && counted && self.left() > 0 {
            self.left.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            panic!("who counts {} panics, as this test wants", key.name());
        }
        metrics::Counter::noop()
    }
    fn register_gauge(&self, _: &metrics::Key, _: &metrics::Metadata<'_>) -> metrics::Gauge {
        metrics::Gauge::noop()
    }
    fn register_histogram(
        &self,
        _: &metrics::Key,
        _: &metrics::Metadata<'_>,
    ) -> metrics::Histogram {
        metrics::Histogram::noop()
    }
}

/// F427: a job whose runner panicked is claimed again once its lease is over.
/// What the runner had written stands, and the page it had under way was
/// dropped with it: it is asked for again, not before that claim.
#[tokio::test]
async fn a_job_whose_runner_panicked_is_taken_up_again() {
    // Two sites, so that both pages are under way at once.
    const OTHER: &str = "shop.other.test";
    let recorder = Panics::at_an_item();
    let _recorder = metrics::set_default_local_recorder(&recorder);
    let mut api = Api::start_with(2, 149, FAST, quick).await;
    for proxy in &api.lab.proxies {
        proxy.route(&format!("{OTHER}:80"), *api.lab.site.address());
    }
    let first = std::sync::atomic::AtomicBool::new(true);
    Mock::given(method("GET"))
        .and(path("/two/1"))
        .respond_with(move |_: &wiremock::Request| {
            // The first answer outlasts the test.
            let first = first.swap(false, std::sync::atomic::Ordering::SeqCst);
            page("One").set_delay(Duration::from_secs(if first { 600 } else { 0 }))
        })
        .mount(&api.lab.site)
        .await;
    Mock::given(method("GET"))
        .and(path("/two/2"))
        .respond_with(page("Two").set_delay(Duration::from_secs(1)))
        .mount(&api.lab.site)
        .await;
    let token = api.key(&[Scope::Jobs, Scope::Fetch]).await;
    let work = api.work();
    let reply = api
        .post(
            &token,
            "/v1/jobs",
            &batch_of(&[Api::url("/two/1"), format!("http://{OTHER}/two/2")]),
        )
        .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();

    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(recorder.left(), 0);
    let mut seen = asked(&api, "/two").await;
    seen.sort();
    assert_eq!(seen, ["/two/1", "/two/1", "/two/2"]);
    let asked_again: jiff_sqlx::Timestamp = sqlx::query_scalar(
        "SELECT started_at FROM attempts JOIN requests ON requests.id = request_id
         WHERE url LIKE '%/two/1'",
    )
    .fetch_one(api.lab.db.store.pool())
    .await
    .unwrap();
    let ended_first: jiff_sqlx::Timestamp =
        sqlx::query_scalar("SELECT min(finished_at) FROM job_items")
            .fetch_one(api.lab.db.store.pool())
            .await
            .unwrap();
    // The lease was renewed no earlier than a third of it before.
    assert!(asked_again.to_jiff() - ended_first.to_jiff() >= jiff::SignedDuration::from_secs(1));
    work.stop().await;
    api.shut_down().await;
}

/// F456: a page whose work panics each time fails, and its site
/// is asked once: the job goes on with the next. So do the files a crawl reads
/// before its pages, and a flow.
#[tokio::test]
async fn a_page_that_panics_each_time_is_asked_for_once() {
    const OTHER: &str = "shop.other.test";
    let good = format!("http://{OTHER}/good/1");
    let bad = |number: u32| Api::url(&format!("/bad/{number}"));
    let crawl = json!({ "type": "crawl", "seeds": [bad(1), good], "max_depth": 0,
                        "use_sitemaps": true, "defaults": { "level": 1 } });
    let flow = json!({ "type": "flow", "level": 3,
                       "actions": [{ "action": "goto", "url": bad(1) }] });
    let batch = batch_of(&[bad(1), bad(2), good.clone()]);
    for (body, pages_asked) in [(batch, 2), (crawl, 1), (flow, 0)] {
        let recorder = Panics {
            at: "kage_attempts_total",
            of: Some(SITE),
            left: usize::MAX.into(),
        };
        let _recorder = metrics::set_default_local_recorder(&recorder);
        let mut api = Api::start_with(8, 149, FAST, quick).await;
        also_serves(&api, OTHER);
        pages(&api, "/bad", page("Bad")).await;
        pages(&api, "/good", page("Good")).await;
        let token = api.key(&[Scope::Jobs, Scope::Fetch, Scope::Crawl]).await;
        let work = api.work();
        let reply = api.post(&token, "/v1/jobs", &body).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
        let id = reply.json()["id"].as_str().unwrap().to_owned();
        let done = api.job_until(&token, &id, ended).await;
        let several = body["type"] != "flow";
        let state = if several { "partial" } else { "failed" };
        assert_eq!(done["state"], state, "{done}");
        for item in api.job_items(&token, &id).await {
            if item["url"] == good {
                assert_eq!(item["state"], "succeeded", "{item}");
            } else {
                assert_eq!(item["error"], "internal", "{item}");
            }
        }
        assert_eq!(asked(&api, "/good").await.len(), usize::from(several));
        assert_eq!(asked(&api, "/bad").await.len(), pages_asked, "{done}");
        if pages_asked == 0 {
            assert_eq!(api.lab.chromium.with(|sidecar| sidecar.flows.len()), 1);
        }
        if body["type"] == "crawl" {
            let files = done["crawl"]["sitemaps"].as_array().unwrap();
            let file = files
                .iter()
                .find(|file| file["url"] == Api::url("/sitemap.xml"));
            assert_eq!(file.unwrap()["state"], "failed", "{done}");
        }
        work.stop().await;
        api.shut_down().await;
    }
}

/// F456, of a fetch that is carried on as a job. One that panics once its
/// result is stored ends as that says.
#[tokio::test]
async fn a_carried_fetch_that_panics_is_asked_for_once() {
    for (at, state) in [
        ("kage_attempts_total", "failed"),
        ("kage_requests_total", "succeeded"),
    ] {
        let recorder = Panics {
            at,
            of: Some(SITE),
            left: usize::MAX.into(),
        };
        let _recorder = metrics::set_default_local_recorder(&recorder);
        let mut api = Api::start_with(8, 149, FAST, |config| {
            quick(config);
            config.scheduler.sync_wall_time = HumanDuration::new(Duration::from_millis(300));
        })
        .await;
        let slow = page("Slow").set_delay(Duration::from_millis(900));
        pages(&api, "/slow", slow).await;
        let token = api.key(&[Scope::Jobs, Scope::Fetch]).await;
        let work = api.work();
        let order = json!({ "url": Api::url("/slow/1"), "level": 1 });
        let reply = api.post(&token, "/v1/fetch", &order).await;
        assert_eq!(reply.status, StatusCode::ACCEPTED, "{:?}", reply.json());
        let id = reply.json()["job_id"].as_str().unwrap().to_owned();
        let done = api.job_until(&token, &id, ended).await;
        assert_eq!(done["state"], state, "{done}");
        let said = match state {
            "failed" => json!("internal"),
            _ => Value::Null,
        };
        let item = &api.job_items(&token, &id).await[0];
        assert_eq!(item["error"], said, "{item}");
        assert_eq!(asked(&api, "/slow").await.len(), 1);
        let request = item["request_id"].as_str().unwrap();
        let result = api.get(&token, &format!("/v1/results/{request}")).await;
        assert_eq!(result.status, StatusCode::OK, "{:?}", result.json());
        assert_eq!(result.json()["reason"], said);
        assert_ne!(recorder.left(), usize::MAX);
        work.stop().await;
        api.shut_down().await;
    }
}

/// A page a second long, asked for by a fetch that is carried on as a job:
/// the job as it ended, its item, and how often the site was asked.
async fn carried_to_its_end(api: &Api, token: &str) -> (Value, Value, usize) {
    let slow = page("Slow").set_delay(Duration::from_millis(900));
    pages(api, "/slow", slow).await;
    let order = json!({ "url": Api::url("/slow/1"), "level": 1 });
    let reply = api.post(token, "/v1/fetch", &order).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{:?}", reply.json());
    let id = reply.json()["job_id"].as_str().unwrap().to_owned();
    let done = api.job_until(token, &id, ended).await;
    let item = api.job_items(token, &id).await.remove(0);
    (done, item, asked(api, "/slow").await.len())
}

/// A server on which a fetch is carried on as a job after 300 ms.
fn carries_soon(config: &mut Config) {
    quick(config);
    config.scheduler.sync_wall_time = HumanDuration::new(Duration::from_millis(300));
}

/// A fetch that is carried on as a job panics, and the database is away as its
/// end is written: that is written once the database is back, and not left to
/// the next claim, which would ask the site again.
#[tokio::test]
async fn a_carried_fetch_that_panics_ends_once_the_database_is_back() {
    let recorder = Panics {
        at: "kage_attempts_total",
        of: Some(SITE),
        left: usize::MAX.into(),
    };
    let _recorder = metrics::set_default_local_recorder(&recorder);
    let mut api = Api::start_with(8, 149, FAST, carries_soon).await;
    let token = api.key(&[Scope::Jobs, Scope::Fetch]).await;
    refuse_one(&api, "results", NOT_NOW).await;
    let work = api.work();
    let (done, item, asks) = carried_to_its_end(&api, &token).await;
    assert_eq!(done["state"], "failed", "{done}");
    assert_eq!(item["error"], "internal", "{item}");
    let request = item["request_id"].as_str().unwrap();
    assert_eq!(reason_of(&api, request).await.as_deref(), Some("internal"));
    assert_eq!(asks, 1);
    // The refused write, and the one that made it.
    assert_eq!(tried(&api, "results").await, 2);
    work.stop().await;
    api.shut_down().await;
}

/// What a fetch that is carried on as a job came to is refused by the database
/// for what it is: the fetch fails, as a job's page does, and its site is not
/// asked again. One that the database could not take just then is taken up
/// again.
#[tokio::test]
async fn a_carried_fetch_that_fails_inside_is_asked_for_once() {
    for (code, state, times) in [(NEVER, "failed", 1), (NOT_NOW, "succeeded", 2)] {
        let mut api = Api::start_with(8, 149, FAST, carries_soon).await;
        let token = api.key(&[Scope::Jobs, Scope::Fetch]).await;
        refuse_one(&api, "results", code).await;
        let work = api.work();
        let (done, item, asks) = carried_to_its_end(&api, &token).await;
        assert_eq!(done["state"], state, "{code}: {done}");
        assert_eq!(asks, times, "{code}: {item}");
        if code == NEVER {
            assert_eq!(item["error"], "internal", "{item}");
            let request = item["request_id"].as_str().unwrap();
            assert_eq!(reason_of(&api, request).await.as_deref(), Some("internal"));
        }
        work.stop().await;
        api.shut_down().await;
    }
}

/// F456, of the sitemap a crawl reads first: it is noted as failed, and the
/// pages are read.
#[tokio::test]
async fn a_sitemap_that_panics_does_not_stop_its_crawl() {
    let recorder = Panics {
        at: "kage_attempts_total",
        of: None,
        left: 1.into(),
    };
    let _recorder = metrics::set_default_local_recorder(&recorder);
    let mut api = Api::start_with(8, 149, FAST, quick).await;
    pages(&api, "/sound", page("Sound")).await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let work = api.work();
    let body = json!({ "type": "crawl", "seeds": [Api::url("/sound/1")], "max_depth": 0,
                       "use_sitemaps": true, "defaults": { "level": 1 } });
    let reply = api.post(&token, "/v1/jobs", &body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(recorder.left(), 0);
    let file = &done["crawl"]["sitemaps"][0];
    assert_eq!(file["url"], Api::url("/sitemap.xml"), "{done}");
    assert_eq!(file["state"], "failed", "{done}");
    // Its request ended with it (F494), and the site was asked once.
    let requests: Vec<(bool, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT requests.finished_at IS NULL, results.outcome, results.reason
         FROM requests LEFT JOIN results ON results.request_id = requests.id
         WHERE requests.spec @> '{\"sitemap\": true}'",
    )
    .fetch_all(api.lab.db.store.pool())
    .await
    .unwrap();
    let internal = (
        false,
        Some("provider_error".to_owned()),
        Some("internal".to_owned()),
    );
    assert_eq!(requests, [internal], "{done}");
    let asked = api.lab.chromium.with(|sidecar| sidecar.navigated.clone());
    let of_file = |one: &&Value| one["url"] == Api::url("/sitemap.xml");
    assert_eq!(asked.iter().filter(of_file).count(), 1, "{asked:?}");
    work.stop().await;
    api.shut_down().await;
}

/// F427, of a fetch that is carried on as a job.
#[tokio::test]
async fn a_carried_fetch_whose_carrier_panicked_ends_its_job() {
    let recorder = Panics::at_an_item();
    let _recorder = metrics::set_default_local_recorder(&recorder);
    let mut api = Api::start_with(1, 149, FAST, |config| {
        quick(config);
        config.scheduler.sync_wall_time = HumanDuration::new(Duration::from_millis(300));
    })
    .await;
    pages(
        &api,
        "/slow",
        page("Slow").set_delay(Duration::from_millis(900)),
    )
    .await;
    let token = api.key(&[Scope::Jobs, Scope::Fetch]).await;
    let work = api.work();
    let order = json!({ "url": Api::url("/slow/1"), "level": 1 });
    let reply = api.post(&token, "/v1/fetch", &order).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{:?}", reply.json());
    let id = reply.json()["job_id"].as_str().unwrap().to_owned();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(recorder.left(), 0);
    assert_eq!(asked(&api, "/slow").await.len(), 1);
    work.stop().await;
    api.shut_down().await;
}

/// F408: `attempts` is locked, and more writes wait for it than the records
/// have places. What a page says of its persona is written all the same: the
/// only persona reads the next page. And both callers have their `202`, though
/// the job they are told of is written as well.
#[tokio::test]
async fn a_lock_on_attempts_keeps_no_persona_and_no_caller_waiting() {
    let mut api = Api::start_with(1, 149, FAST, |config| {
        quick(config);
        config.scheduler.sync_wall_time = HumanDuration::from_secs(1);
    })
    .await;
    pages(&api, "/free", page("Free")).await;
    let token = api.key(&[Scope::Jobs, Scope::Fetch]).await;
    let mut holder = PgConnection::connect(&api.lab.db.url).await.unwrap();
    sqlx::raw_sql("BEGIN; LOCK TABLE attempts IN SHARE MODE")
        .execute(&mut holder)
        .await
        .unwrap();
    let mut others = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let store = api.lab.db.store.clone();
        let persona = api.lab.personas[0].id;
        let attempt = flow_attempt(RequestId::new(), persona, Timestamp::now(), Api::url("/"));
        others.spawn(async move { store.attempts().insert(&attempt).await });
    }
    let mut waiting = 0_i64;
    for _ in 0..1000 {
        waiting = sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks
             WHERE NOT granted AND relation = 'attempts'::regclass",
        )
        .fetch_one(&mut holder)
        .await
        .unwrap();
        if waiting >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(waiting >= 2, "{waiting} writes wait");

    let fetch = |number: u32| {
        let order = json!({ "url": Api::url(&format!("/free/{number}")), "level": 1 });
        let (api, token) = (&api, &token);
        async move { api.post(token, "/v1/fetch", &order).await }
    };
    let both = async { tokio::join!(fetch(1), fetch(2)) };
    let (one, two) = tokio::time::timeout(Duration::from_secs(20), both)
        .await
        .expect("a caller waits for the lock");
    for tries in 0.. {
        if asked(&api, "/free").await.len() == 2 {
            break;
        }
        assert!(tries < 1000, "the persona waits for the lock");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    sqlx::raw_sql("ROLLBACK")
        .execute(&mut holder)
        .await
        .unwrap();
    for reply in [one, two] {
        assert_eq!(reply.status, StatusCode::ACCEPTED, "{:?}", reply.json());
        let job = reply.json()["job_id"].as_str().unwrap().to_owned();
        let done = api.job_until(&token, &job, ended).await;
        assert_eq!(done["state"], "succeeded", "{done}");
    }
    // They belong to no request, and are refused for it.
    assert!(others.join_all().await.iter().all(Result::is_err));
    assert_eq!(asked(&api, "/free").await.len(), 2);
    api.shut_down().await;
}

/// Works until the site was asked `asks` times for pages under `prefix`, and
/// is killed there. The leases it held are over at once, not after their time.
async fn killed_at(api: &Api, prefix: &str, asks: usize) {
    let work = api.work();
    for _ in 0..3000 {
        if asked(api, prefix).await.len() >= asks {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(asked(api, prefix).await.len(), asks, "{prefix}");
    work.kill().await;
    left_by_the_killed(api).await;
}

/// How many workers in a row the only job lost.
async fn lost_by(api: &Api) -> i32 {
    sqlx::query_scalar("SELECT lost_leases FROM jobs")
        .fetch_one(api.lab.db.store.pool())
        .await
        .unwrap()
}

/// F434: a job that lost five workers in a row, with no item ended in between,
/// is ended by the next claim. The site is asked no more, and the caller hears
/// of it as of any other end.
#[tokio::test]
async fn a_job_that_loses_five_workers_in_a_row_is_ended() {
    let receiver = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/hooks"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&receiver)
        .await;
    let origin = receiver.uri();
    let listed = origin.clone();
    let mut api = Api::start_with(2, 149, FAST, move |config| {
        quick(config);
        // The receiver is the operator's own, on this machine.
        config.webhooks.allowed_origins = vec![listed.clone()];
        config.webhooks.private_origins = vec![listed];
    })
    .await;
    let never = page("Never").set_delay(Duration::from_secs(600));
    pages(&api, "/taken", never).await;
    let token = api.key(&[Scope::Jobs, Scope::Fetch]).await;
    let mut order = batch_of(&urls("/taken", 2));
    order["webhook"] =
        json!({ "url": format!("{origin}/hooks"), "secret": "a-secret-of-the-receivers-0001" });
    let reply = api.post(&token, "/v1/jobs", &order).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    for asks in 1..=5 {
        killed_at(&api, "/taken", asks).await;
        assert_eq!(lost_by(&api).await, i32::try_from(asks).unwrap() - 1);
    }

    let work = api.work();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "failed", "{done}");
    assert_eq!(done["error"], "worker_lost", "{done}");
    let items = api.job_items(&token, &id).await;
    assert_eq!(items.len(), 2);
    for item in &items {
        assert_eq!(item["state"], "failed", "{item}");
        assert_eq!(item["error"], "worker_lost", "{item}");
    }
    let request = items[0]["request_id"].as_str().unwrap();
    let result = api.get(&token, &format!("/v1/results/{request}")).await;
    assert_eq!(result.status, StatusCode::OK, "{:?}", result.json());
    assert_eq!(result.json()["outcome"], "provider_error");
    assert_eq!(result.json()["reason"], "worker_lost");
    let told = until_delivered(&receiver, "/hooks", 1).await;
    assert_eq!(hook_header(&told[0], "x-kage-event"), "job.failed");
    let event: Value = serde_json::from_slice(&told[0].body).unwrap();
    assert_eq!(event["job"]["error"], "worker_lost", "{event}");
    assert_eq!(asked(&api, "/taken").await.len(), 5);
    work.stop().await;
    api.shut_down().await;
}

/// F434: an item that ends starts the count anew. This job loses six workers,
/// three for each of its pages, and is done all the same.
#[tokio::test]
async fn a_job_that_gets_on_between_its_losses_is_not_ended() {
    let mut api = Api::start_with(2, 149, FAST, quick).await;
    let counts = [0, 0].map(std::sync::atomic::AtomicUsize::new);
    Mock::given(method("GET"))
        .and(path_regex("^/on/[12]$"))
        .respond_with(move |request: &wiremock::Request| {
            let count = &counts[usize::from(request.url.path().ends_with('2'))];
            let before = count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            page("On").set_delay(Duration::from_secs(if before < 3 { 600 } else { 0 }))
        })
        .mount(&api.lab.site)
        .await;
    let token = api.key(&[Scope::Jobs, Scope::Fetch]).await;
    let order = batch_of(&urls("/on", 2));
    let reply = api.post(&token, "/v1/jobs", &order).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    // The fourth ask is answered, and the fifth is for the second page.
    for asks in [1, 2, 3, 5, 6, 7] {
        killed_at(&api, "/on", asks).await;
    }
    let work = api.work();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(done["error"], Value::Null, "{done}");
    assert_eq!(asked(&api, "/on").await.len(), 8);
    work.stop().await;
    api.shut_down().await;
}

/// F434, of a fetch that was carried on as a job: whoever carried it is the
/// first of the five.
#[tokio::test]
async fn a_carried_fetch_that_loses_five_workers_in_a_row_ends() {
    let mut api = Api::start_with(2, 149, FAST, quick).await;
    let never = page("Never").set_delay(Duration::from_secs(600));
    pages(&api, "/carried", never).await;
    let (key, token) = api
        .key_with(&[Scope::Fetch, Scope::Jobs], common::ROOMY)
        .await;
    let spec = json!({ "url": Api::url("/carried/1"), "level": 1 });
    let store = api.lab.store();
    let (job, request) = left_by_a_carrier(store, key, Level::Emulated, spec).await;
    for asks in 1..=4 {
        killed_at(&api, "/carried", asks).await;
        assert_eq!(lost_by(&api).await, i32::try_from(asks).unwrap());
    }

    let work = api.work();
    let done = api.job_until(&token, &job.to_string(), ended).await;
    assert_eq!(done["state"], "failed", "{done}");
    assert_eq!(done["error"], "worker_lost", "{done}");
    let result = api.get(&token, &format!("/v1/results/{request}")).await;
    assert_eq!(result.status, StatusCode::OK, "{:?}", result.json());
    assert_eq!(result.json()["reason"], "worker_lost");
    assert_eq!(asked(&api, "/carried").await.len(), 4);
    work.stop().await;
    api.shut_down().await;
}

/// What this test's thread logs.
#[derive(Clone, Default)]
struct Log(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The jobs the log says others wait for, in order.
fn waited_for(log: &Log, jobs: &[String]) -> Vec<usize> {
    let said = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    said.lines()
        .filter(|line| line.contains("jobs that lost their worker wait for one"))
        .map(|line| jobs.iter().position(|job| line.contains(job)).unwrap())
        .collect()
}

/// F449: one job kills the server each time its page is asked for, beside
/// three whose page takes a while. They end `succeeded`, it ends
/// `worker_lost`; and the log says once for which of them the others wait.
#[tokio::test]
async fn a_job_that_kills_its_server_does_not_end_the_jobs_beside_it() {
    let mut api = Api::start_with(8, 149, FAST, quick).await;
    let never = page("Never").set_delay(Duration::from_secs(600));
    pages(&api, "/killer", never).await;
    let let_go = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let answers = Arc::clone(&let_go);
    Mock::given(method("GET"))
        .and(path_regex("^/sound/\\d+$"))
        .respond_with(move |_: &wiremock::Request| {
            let soon = answers.load(std::sync::atomic::Ordering::SeqCst);
            page("Sound").set_delay(Duration::from_secs(if soon { 3 } else { 600 }))
        })
        .mount(&api.lab.site)
        .await;
    let token = api.key(&[Scope::Jobs, Scope::Fetch]).await;
    let mut jobs = Vec::new();
    for url in ["/sound/1", "/killer/1", "/sound/2", "/sound/3"] {
        let order = batch_of(&[Api::url(url)]);
        let reply = api.post(&token, "/v1/jobs", &order).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
        jobs.push(reply.json()["id"].as_str().unwrap().to_owned());
    }
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .finish();
    // With one subscriber alone, a test beside this one that reaches a log line
    // first would have it off for all.
    let _second = tracing::Dispatch::new(tracing_subscriber::fmt().finish());
    let _logging = tracing::subscriber::set_default(subscriber);

    // All four are worked at once, and lose four workers.
    for asks in 1..=4 {
        let work = api.work();
        until_asked(&api, "/sound", 3 * asks).await;
        until_asked(&api, "/killer", asks).await;
        work.kill().await;
        left_by_the_killed(&api).await;
    }
    assert_eq!(waited_for(&log, &jobs).len(), 0);
    // From here on a page is read when its reader lives for three seconds.
    let_go.store(true, std::sync::atomic::Ordering::SeqCst);
    let work = api.work();
    until_asked(&api, "/killer", 5).await;
    work.kill().await;
    left_by_the_killed(&api).await;
    assert_eq!(waited_for(&log, &jobs), [0, 1], "each once");

    let work = api.work();
    for (place, job) in jobs.iter().enumerate() {
        let done = api.job_until(&token, job, ended).await;
        let (state, error) = match place {
            1 => ("failed", json!("worker_lost")),
            _ => ("succeeded", Value::Null),
        };
        assert_eq!((&done["state"], &done["error"]), (&json!(state), &error));
    }
    assert_eq!(asked(&api, "/killer").await.len(), 5);
    assert_eq!(asked(&api, "/sound").await.len(), 3 * 4 + 3);
    // The one that is only to be ended waits for the last of them as well.
    assert_eq!(waited_for(&log, &jobs), [0, 1, 2, 3]);
    work.stop().await;
    api.shut_down().await;
}

/// The leases of a server that was killed are over.
async fn left_by_the_killed(api: &Api) {
    sqlx::query("UPDATE jobs SET lease_until = now() - interval '1 hour' WHERE worker IS NOT NULL")
        .execute(api.lab.db.store.pool())
        .await
        .unwrap();
}

/// A batch, a crawl and a flow of one page that waits a minute for the pace of
/// the one persona ([`persona_has_read`]).
fn paced_jobs() -> [Value; 3] {
    let waiting = Api::url("/visit/2");
    let paced = one_seat(60_000);
    [
        json!({ "type": "batch", "urls": [waiting],
                "defaults": { "level": 1, "pacing": paced } }),
        json!({ "type": "crawl", "seeds": [waiting], "max_depth": 0,
                "defaults": { "level": 1, "pacing": paced } }),
        json!({ "type": "flow", "level": 3, "pacing": paced,
                "actions": [{ "action": "goto", "url": waiting }] }),
    ]
}

/// Leaves a job as a server left it that is gone, and that `lost` others were
/// before; its lease ends `lease` from now.
async fn lost_its_worker(api: &Api, job: &str, lost: i32, lease: &str) {
    sqlx::query(
        "UPDATE jobs SET lost_leases = $2, state = 'running', worker = gen_random_uuid(),
                lease_until = now() + $3::interval
         WHERE id = $1::uuid",
    )
    .bind(job)
    .bind(lost)
    .bind(lease)
    .execute(api.lab.db.store.pool())
    .await
    .unwrap();
}

/// F449: a job that lost a worker and whose page waits in the scheduler, five
/// minutes if need be, is given back when one on its last chance waits for it.
#[tokio::test]
async fn a_job_that_waits_gives_way_to_one_on_its_last_chance() {
    const OTHER: &str = "shop.other.test";
    let mut api = Api::start_with(1, 149, FAST, quick).await;
    also_serves(&api, OTHER);
    pages(&api, "/free", page("Free")).await;
    let token = api.key(&[Scope::Jobs, Scope::Fetch, Scope::Crawl]).await;
    let work = api.work();
    persona_has_read(&api, &token).await;
    work.stop().await;
    for (n, body) in (1..).zip(paced_jobs()) {
        let mut jobs = Vec::new();
        let free = batch_of(&[format!("http://{OTHER}/free/{n}")]);
        for (body, lost, lease) in [(&body, 0, "-1 hour"), (&free, 3, "1 hour")] {
            let reply = api.post(&token, "/v1/jobs", body).await;
            assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
            let job = reply.json()["id"].as_str().unwrap().to_owned();
            lost_its_worker(&api, &job, lost, lease).await;
            jobs.push(job);
        }
        let work = api.work();
        for _ in 0..600 {
            if !requests_of(&api, &jobs[0]).await.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // The other's lease is over only now.
        lost_its_worker(&api, &jobs[1], 3, "-1 hour").await;
        let done = api.job_until(&token, &jobs[1], ended).await;
        assert_eq!(done["state"], "succeeded", "{done}");
        work.stop().await;
        let cancel = format!("/v1/jobs/{}/cancel", jobs[0]);
        api.call(Method::POST, &cancel, Some(&token), None).await;
    }
    assert_eq!(asked(&api, "/visit").await.len(), 1);
    api.shut_down().await;
}

/// F449: a job on its last chance whose page waits for the one persona's pace,
/// a minute, is given back for it, and those that lost a worker too run
/// meanwhile. A job in hand waits that out in the scheduler otherwise, and a
/// wait of less than half a minute, the last case's, by itself.
#[tokio::test]
async fn nobody_waits_for_a_job_that_waits_itself() {
    const OTHER: &str = "shop.other.test";
    let mut api = Api::start_with(1, 149, FAST, quick).await;
    also_serves(&api, OTHER);
    pages(&api, "/free", page("Free")).await;
    let token = api.key(&[Scope::Jobs, Scope::Fetch, Scope::Crawl]).await;
    let work = api.work();
    persona_has_read(&api, &token).await;
    work.stop().await;
    let [batch, crawl, flow] = paced_jobs();
    let bodies = [batch, crawl, flow, batch_of(&[Api::url("/visit/3")])];
    for (n, body) in (1..).zip(bodies) {
        let mut jobs = Vec::new();
        let free = batch_of(&[format!("http://{OTHER}/free/{n}")]);
        for body in [&body, &free] {
            let reply = api.post(&token, "/v1/jobs", body).await;
            assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
            jobs.push(reply.json()["id"].as_str().unwrap().to_owned());
        }
        for (job, lost) in jobs.iter().zip([3, 0]) {
            lost_its_worker(&api, job, lost, "-1 hour").await;
        }
        let mut over = None;
        if n == 4 {
            put_off(&api, &jobs[0], 0, "domain_paused", 28.0).await;
            over = Some(not_before(&api.job_items(&token, &jobs[0]).await[0]));
        }
        let work = api.work();
        let done = api.job_until(&token, &jobs[1], ended).await;
        assert_eq!(done["state"], "succeeded", "{done}");
        if let Some(over) = over {
            let ended: Timestamp = done["finished_at"].as_str().unwrap().parse().unwrap();
            assert!(ended < over, "{ended} is not before {over}");
        }
        let paused = api.get(&token, &format!("/v1/jobs/{}", jobs[0])).await;
        let paused = paused.json();
        assert_eq!(paused["state"], "paused", "{paused}");
        work.stop().await;
        let cancel = format!("/v1/jobs/{}/cancel", jobs[0]);
        api.call(Method::POST, &cancel, Some(&token), None).await;
    }
    assert_eq!(asked(&api, "/visit").await.len(), 1);
    api.shut_down().await;
}

/// Level 0 while every plain exit of the pool's own is down: a fetch is told
/// so with a time to ask again, a batch reads its other site and waits, and
/// so does a crawl, whose sitemap goes the same way. Nothing leaves by a
/// persona's address meanwhile, and all of it by the exit once it is back.
#[tokio::test]
async fn level_zero_waits_for_a_plain_exit_and_the_rest_of_a_job_goes_on() {
    let mut api = Api::start_with(3, 149, FAST, quick).await;
    pages(&api, "/x", page("A page")).await;
    let map = format!(
        "<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\"><url><loc>{}</loc></url>\
         </urlset>",
        Api::url("/x/4")
    );
    Mock::given(method("GET"))
        .and(path("/sitemap.xml"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(map, "application/xml"))
        .mount(&api.lab.site)
        .await;
    let exit = TestProxy::start().await;
    exit.route(&format!("{SITE}:80"), *api.lab.site.address());
    let provider_ref = api.lab.provider.add("", &exit);
    api.lab.pool.reconcile().await.unwrap();
    let live = api.lab.pool.live().await.unwrap();
    let row = live.iter().find(|row| row.provider_ref == provider_ref);
    let listed = row.unwrap().id;
    for proxy in &api.lab.proxies {
        proxy.route("news.test:80", *api.lab.site.address());
    }
    let token = api.key(&[Scope::Fetch, Scope::Jobs, Scope::Crawl]).await;

    let body = json!({ "url": Api::url("/x/1"), "level": 0 });
    let told = api.post(&token, "/v1/fetch", &body).await;
    assert_eq!(told.status, StatusCode::OK, "{:?}", told.json());
    let told = told.json();
    assert_eq!(told["reason"], "plain_exit_unavailable", "{told}");
    assert!(told["retry_at"].is_string(), "{told}");
    assert_eq!(told["attempts"], json!([]), "{told}");

    let work = api.work();
    let batch = json!({
        "type": "batch",
        "items": [{ "url": Api::url("/x/2") }, { "url": "http://news.test/x/3", "level": 1 }],
        "defaults": { "level": 0 },
    });
    let crawl = json!({
        "type": "crawl", "seeds": [Api::url("/x/5")], "use_sitemaps": true, "max_depth": 0,
        "defaults": { "level": 0 },
    });
    let mut jobs = Vec::new();
    for body in [batch, crawl] {
        let created = api.post(&token, "/v1/jobs", &body).await;
        assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
        jobs.push(created.json()["id"].as_str().unwrap().to_owned());
    }
    for (job, read) in jobs.iter().zip([1, 0]) {
        let paused = api
            .job_until(&token, job, |job| ended(job) || job["state"] == "paused")
            .await;
        assert_eq!(
            paused["paused"]["reason"], "plain_exit_unavailable",
            "{paused}"
        );
        assert!(paused["paused"]["until"].is_string(), "{paused}");
        assert_eq!(paused["items"]["succeeded"], read, "{paused}");
        assert_eq!(paused["items"]["failed"], 0, "{paused}");
    }
    assert_eq!(asked(&api, "/x/3").await.len(), 1);
    assert_eq!(api.lab.site.received_requests().await.unwrap().len(), 1);
    assert_eq!(count(&api, "site_scouts").await, 0);

    // The exit is back, and what the jobs waited for is over.
    api.lab.probe_ok(listed, 77).await;
    for change in [
        "UPDATE job_items SET not_before = now() - interval '1 second' WHERE finished_at IS NULL",
        "UPDATE jobs SET paused_until = now() - interval '1 second' WHERE finished_at IS NULL",
    ] {
        sqlx::query(change)
            .execute(api.lab.store().pool())
            .await
            .unwrap();
    }
    for job in &jobs {
        let done = api.job_until(&token, job, ended).await;
        assert_eq!(done["state"], "succeeded", "{done}");
    }
    // Two pages of the crawl, its sitemap and the batch's page.
    assert_eq!(exit.plain().len(), 4);
    assert_eq!(count(&api, "site_scouts").await, 0);
    work.stop().await;
    api.shut_down().await;
}
