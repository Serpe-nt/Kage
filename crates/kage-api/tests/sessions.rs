//! Sessions through the API (spec §5, §16.3): opened by `POST
//! /v1/sessions` and by nothing else, pinned to one persona, a key's own.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::too_many_lines)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::http::{Method, StatusCode};
use common::Api;
use common::sched::lab::{FAST, article};
use jiff::{SignedDuration, Timestamp};
use kage_core::config::{Config, EgressMode};
use kage_core::domain::{Declaration, Persona, Scope};
use kage_core::duration::HumanDuration;
use kage_persona::{PersonaManager, PersonaParts};
use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

async fn serve(api: &Api, at: &str) {
    Mock::given(method("GET"))
        .and(path(at))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/html; charset=utf-8")
                .set_body_string(article("A page")),
        )
        .mount(&api.lab.site)
        .await;
}

/// The persona a session of any key is pinned to.
async fn persona_of(api: &Api, session: &str) -> uuid::Uuid {
    sqlx::query_scalar("SELECT persona_id FROM sessions WHERE id = $1")
        .bind(session)
        .fetch_one(api.lab.store().pool())
        .await
        .unwrap()
}

/// The scout of the lab's site, when it has one.
async fn scout_of_site(api: &Api) -> Option<uuid::Uuid> {
    sqlx::query_scalar("SELECT persona_id FROM site_scouts WHERE site = 'kage.test'")
        .fetch_optional(api.lab.store().pool())
        .await
        .unwrap()
}

/// The manager of a server that starts over the same store and pool after
/// `egress.mode` was changed to `direct`.
fn direct_manager(api: &Api) -> Arc<PersonaManager> {
    let mut config = api.lab.config.clone();
    config.egress.mode = EgressMode::Direct;
    let parts = PersonaParts {
        store: api.lab.store().clone(),
        pool: Arc::clone(&api.lab.pool),
        sidecars: api.lab.manager.sidecars().clone(),
        http: Arc::clone(api.lab.manager.http()),
        alerts: api.lab.alerts.clone(),
        config,
        echo_trust_anchor: None,
    };
    Arc::new(PersonaManager::new(parts).unwrap())
}

/// That server's API, with nothing in memory.
fn direct_api(api: &Api, manager: &Arc<PersonaManager>) -> Router {
    api.with_parts(|parts| {
        let mut config = (*parts.config).clone();
        config.egress.mode = EgressMode::Direct;
        parts.config = Arc::new(config);
        if let Some(engine) = &mut parts.engine {
            engine.personas = Arc::clone(manager);
        }
    })
}

/// A row of the host's own, and the persona that stands for it.
async fn host_persona(api: &Api, manager: &PersonaManager) -> Persona {
    let declared = Declaration {
        country: "DE".parse().unwrap(),
        locale: None,
        timezone: None,
    };
    let rows = api
        .lab
        .pool
        .keep_host_rows(1, Some(&declared))
        .await
        .unwrap();
    manager.ensure(rows[0].id).await.unwrap().unwrap()
}

/// Whether `/readyz` counts a persona.
async fn persona_ready(server: &Router) -> Value {
    let sent = common::request(Method::GET, "/readyz", None, None);
    common::ask(server, sent).await.json()["checks"]["persona"].clone()
}

/// Asks a server for a session.
async fn open_at(server: &Router, token: &str, body: &Value) -> common::Reply {
    let sent = common::request(Method::POST, "/v1/sessions", Some(token), Some(body));
    common::ask(server, sent).await
}

/// F648: after a change to `direct` the pool's personas made Kage ready and
/// got sessions in which nothing could be fetched. They count for nothing, and
/// a session one of them had has ended.
#[tokio::test]
async fn under_direct_the_pools_personas_get_no_session_and_make_nothing_ready() {
    let mut api = Api::start(1, 149, FAST).await;
    let token = api.key(&[Scope::Fetch, Scope::Sessions]).await;
    let early = json!({ "id": "early" });
    let opened = open_at(&api.router, &token, &early).await;
    assert_eq!(opened.status, StatusCode::CREATED, "{:?}", opened.json());
    assert_eq!(persona_ready(&api.router).await, json!(true));

    let manager = direct_manager(&api);
    let direct = direct_api(&api, &manager);
    assert_eq!(persona_ready(&direct).await, json!(false));
    open_at(&direct, &token, &json!({}))
        .await
        .problem(StatusCode::CONFLICT, "no_matching_persona");
    // Looked at, and named by a fetch.
    let look = common::request(Method::GET, "/v1/sessions/early", Some(&token), None);
    common::ask(&direct, look)
        .await
        .problem(StatusCode::NOT_FOUND, "session_not_found");
    let fetch = json!({ "url": Api::url("/a"), "level": 1, "session_id": "early" });
    let fetch = common::request(Method::POST, "/v1/fetch", Some(&token), Some(&fetch));
    common::ask(&direct, fetch)
        .await
        .problem(StatusCode::NOT_FOUND, "session_not_found");

    let host = host_persona(&api, &manager).await;
    // A server of its own: an answer about readiness is reused for a while.
    let direct = direct_api(&api, &manager);
    assert_eq!(persona_ready(&direct).await, json!(true));
    let again = open_at(&direct, &token, &early).await;
    assert_eq!(again.status, StatusCode::CREATED, "{:?}", again.json());
    assert_eq!(persona_of(&api, "early").await, host.id.as_uuid());
    api.shut_down().await;
}

/// F648, the way back: a host persona makes nothing ready under `proxies`,
/// and gets no session there.
#[tokio::test]
async fn under_proxies_a_host_persona_gets_no_session_and_makes_nothing_ready() {
    let mut api = Api::start(0, 149, FAST).await;
    let token = api.key(&[Scope::Sessions]).await;
    let manager = direct_manager(&api);
    host_persona(&api, &manager).await;
    let direct = direct_api(&api, &manager);
    assert_eq!(persona_ready(&direct).await, json!(true));
    let early = open_at(&direct, &token, &json!({ "id": "early" })).await;
    assert_eq!(early.status, StatusCode::CREATED, "{:?}", early.json());

    assert_eq!(persona_ready(&api.router).await, json!(false));
    open_at(&api.router, &token, &json!({}))
        .await
        .problem(StatusCode::CONFLICT, "no_matching_persona");
    let look = common::request(Method::GET, "/v1/sessions/early", Some(&token), None);
    common::ask(&api.router, look)
        .await
        .problem(StatusCode::NOT_FOUND, "session_not_found");
    api.shut_down().await;
}

/// QA round four's pool0-04: a session for a site was pinned to the
/// site's scout and read the site as a person, from the
/// address its level 0 leaves by (spec §14, §25). A session for the
/// site is never pinned to its scout, and one whose persona is the
/// scout fetches nothing there: `409 session_persona_conflict`,
/// `site.scout`, for a fetch and for a job.
#[tokio::test]
async fn the_sites_scout_is_never_a_sessions_persona_there() {
    let mut api = Api::start(2, 149, FAST).await;
    let token = api.key(&[Scope::Fetch, Scope::Jobs, Scope::Sessions]).await;
    serve(&api, "/a").await;

    // A session opened before the site had a scout, whose persona the
    // site's scout is now.
    let early = api
        .post(&token, "/v1/sessions", &json!({ "id": "early" }))
        .await;
    assert_eq!(early.status, StatusCode::CREATED, "{:?}", early.json());
    let scout = persona_of(&api, "early").await;
    // A job of that session accepted before then.
    let accepted = api
        .post(
            &token,
            "/v1/jobs",
            &json!({
                "type": "batch",
                "urls": [Api::url("/a")],
                "defaults": { "level": 1 },
                "session_id": "early",
            }),
        )
        .await;
    assert_eq!(
        accepted.status,
        StatusCode::CREATED,
        "{:?}",
        accepted.json()
    );
    let accepted = accepted.json()["id"].as_str().unwrap().to_owned();
    // The operator gives the site a scout until it is that persona: the
    // first is drawn, the next is never the one the site had.
    let admin = api.key(&[Scope::Admin]).await;
    for _ in 0..2 {
        if scout_of_site(&api).await == Some(scout) {
            break;
        }
        let reply = api
            .post(&admin, "/v1/admin/sites/kage.test/scout", &json!({}))
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.json());
    }
    assert_eq!(scout_of_site(&api).await, Some(scout));

    // It fetches nothing of the site.
    let reply = api
        .post(
            &token,
            "/v1/fetch",
            &json!({ "url": Api::url("/a"), "level": 1, "session_id": "early" }),
        )
        .await;
    let problem = reply.problem(StatusCode::CONFLICT, "session_persona_conflict");
    assert_eq!(problem["constraint"], "site.scout");
    assert_eq!(problem["session_id"], "early");
    let job = api
        .post(
            &token,
            "/v1/jobs",
            &json!({
                "type": "batch",
                "urls": [Api::url("/a")],
                "defaults": { "level": 1 },
                "session_id": "early",
            }),
        )
        .await;
    let problem = job.problem(StatusCode::CONFLICT, "session_persona_conflict");
    assert_eq!(problem["constraint"], "site.scout");
    // The job accepted before: its item is refused when it runs.
    let work = api.work();
    let done = api
        .job_until(&token, &accepted, |job| {
            matches!(
                job["state"].as_str(),
                Some("succeeded" | "partial" | "failed" | "cancelled")
            )
        })
        .await;
    assert_eq!(done["state"], "failed", "{done}");
    let items = api.job_items(&token, &accepted).await;
    assert_eq!(items[0]["error"], "session_persona_conflict", "{items:?}");
    work.stop().await;
    assert!(api.lab.received("/a").await.is_empty());
    // Asked to stay with the site, the open session is a conflict too.
    let reply = api
        .post(
            &token,
            "/v1/sessions",
            &json!({ "id": "early", "domain": "shop.kage.test" }),
        )
        .await;
    assert_eq!(
        reply.problem(StatusCode::CONFLICT, "session_persona_conflict")["constraint"],
        "site.scout"
    );

    // A new session for the site is never pinned to its scout.
    for id in ["s1", "s2", "s3", "s4"] {
        let opened = api
            .post(
                &token,
                "/v1/sessions",
                &json!({ "id": id, "domain": "www.kage.test" }),
            )
            .await;
        assert_eq!(opened.status, StatusCode::CREATED, "{:?}", opened.json());
        assert_ne!(persona_of(&api, id).await, scout, "{id}");
    }
    let reply = api
        .post(
            &token,
            "/v1/fetch",
            &json!({ "url": Api::url("/a"), "level": 1, "session_id": "s1" }),
        )
        .await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.json());
    assert_eq!(reply.json()["outcome"], "ok");
    // The early session still reads any other site.
    let other = api
        .post(
            &token,
            "/v1/sessions",
            &json!({ "id": "early", "domain": "other.example" }),
        )
        .await;
    assert_eq!(other.status, StatusCode::OK, "{:?}", other.json());
    api.shut_down().await;
}

/// QA round four's F248: a session opened for a site before the site had
/// a scout could get its own persona made the scout later, and then read
/// nothing more of the site (`site.scout`). The session records its
/// domain, and while it is open its persona is never chosen as the site's
/// scout: the operator's word gives the site the other persona, and then
/// nobody, and the session reads the site.
#[tokio::test]
async fn a_sessions_persona_never_becomes_the_scout_of_its_site() {
    let mut api = Api::start(2, 149, FAST).await;
    let token = api.key(&[Scope::Fetch, Scope::Sessions]).await;
    serve(&api, "/a").await;

    let opened = api
        .post(
            &token,
            "/v1/sessions",
            &json!({ "id": "visit", "domain": "WWW.kage.test" }),
        )
        .await;
    assert_eq!(opened.status, StatusCode::CREATED, "{:?}", opened.json());
    assert_eq!(scout_of_site(&api).await, None);
    let visitor = persona_of(&api, "visit").await;
    let domain: Option<String> =
        sqlx::query_scalar("SELECT domain FROM sessions WHERE id = 'visit'")
            .fetch_one(api.lab.store().pool())
            .await
            .unwrap();
    assert_eq!(domain.as_deref(), Some("www.kage.test"));

    // The operator gives the site a scout, and then another: the first is
    // the other persona, and nobody else may ask after it.
    let admin = api.key(&[Scope::Admin]).await;
    let first = api
        .post(&admin, "/v1/admin/sites/kage.test/scout", &json!({}))
        .await;
    assert_eq!(first.status, StatusCode::OK, "{:?}", first.json());
    let scout = scout_of_site(&api).await.unwrap();
    assert_ne!(scout, visitor);
    let second = api
        .post(&admin, "/v1/admin/sites/kage.test/scout", &json!({}))
        .await;
    second.problem(StatusCode::CONFLICT, "no_matching_persona");
    assert_eq!(scout_of_site(&api).await, Some(scout));

    // The session reads the site.
    let reply = api
        .post(
            &token,
            "/v1/fetch",
            &json!({ "url": Api::url("/a"), "level": 1, "session_id": "visit" }),
        )
        .await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.json());
    assert_eq!(reply.json()["outcome"], "ok");
    assert_eq!(api.lab.received("/a").await.len(), 1);
    api.shut_down().await;
}

#[tokio::test]
async fn a_session_is_opened_once_looked_at_and_ended() {
    let mut api = Api::start(2, 149, FAST).await;
    let token = api.key(&[Scope::Sessions]).await;
    let other = api.key(&[Scope::Sessions]).await;
    let admin = api.key(&[Scope::Sessions, Scope::Admin]).await;

    // New: 201, and the persona behind the id is said.
    let reply = api
        .post(&token, "/v1/sessions", &json!({ "id": "proj-a-42" }))
        .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let session = reply.json();
    assert_eq!(session["id"], "proj-a-42");
    let handle = session["persona"]["id"].as_str().unwrap().to_owned();
    assert!(handle.starts_with("p_"), "{handle}");
    assert_eq!(session["persona"]["engine"], "chromium");
    assert_eq!(session["persona"]["country"], "DE");
    assert!(session["created_at"].is_string() && session["expires_at"].is_string());

    // Open already: 200, the same session and the same persona.
    let reply = api
        .post(&token, "/v1/sessions", &json!({ "id": "proj-a-42" }))
        .await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.json()["persona"]["id"], handle);
    assert_eq!(reply.json()["created_at"], session["created_at"]);

    // Looking at it is not using it.
    let seen = api.get(&token, "/v1/sessions/proj-a-42").await;
    assert_eq!(seen.status, StatusCode::OK);
    assert_eq!(seen.json()["persona"]["id"], handle);
    assert_eq!(seen.json()["last_used_at"], reply.json()["last_used_at"]);

    // Without an id the server makes one, and the second session goes to
    // the persona with fewer of them.
    let made = api.post(&token, "/v1/sessions", &json!({})).await;
    assert_eq!(made.status, StatusCode::CREATED);
    let made = made.json();
    let made_id = made["id"].as_str().unwrap();
    assert!(!made_id.is_empty() && made_id != "proj-a-42");
    assert_ne!(made["persona"]["id"], handle);

    // A session is its key's: another key has none under the id, may open
    // its own under the same one, and sees the persona under another
    // handle. An admin sees the persona as it is.
    api.get(&other, "/v1/sessions/proj-a-42")
        .await
        .problem(StatusCode::NOT_FOUND, "session_not_found");
    api.delete(&other, "/v1/sessions/proj-a-42")
        .await
        .problem(StatusCode::NOT_FOUND, "session_not_found");
    let theirs = api
        .post(&other, "/v1/sessions", &json!({ "id": "proj-a-42" }))
        .await;
    assert_eq!(theirs.status, StatusCode::CREATED);
    assert!(
        api.lab
            .personas
            .iter()
            .all(|persona| persona.id.to_string() != handle)
    );
    let own = api
        .post(&admin, "/v1/sessions", &json!({ "id": "ops" }))
        .await
        .json();
    let real = own["persona"]["id"].as_str().unwrap();
    assert!(
        api.lab
            .personas
            .iter()
            .any(|persona| persona.id.to_string() == real),
        "{real}"
    );

    // Ended: 204, and the id is free; the next one under it is new.
    assert_eq!(
        api.delete(&token, "/v1/sessions/proj-a-42").await.status,
        StatusCode::NO_CONTENT
    );
    api.get(&token, "/v1/sessions/proj-a-42")
        .await
        .problem(StatusCode::NOT_FOUND, "session_not_found");
    api.delete(&token, "/v1/sessions/proj-a-42")
        .await
        .problem(StatusCode::NOT_FOUND, "session_not_found");
    let reopened = api
        .post(&token, "/v1/sessions", &json!({ "id": "proj-a-42" }))
        .await;
    assert_eq!(reopened.status, StatusCode::CREATED);
    // The other key's session under that id was never touched.
    assert_eq!(
        api.get(&other, "/v1/sessions/proj-a-42").await.status,
        StatusCode::OK
    );

    // What is not an id, and what is not a request.
    for id in ["has space", "", "ü", &"x".repeat(65)] {
        let reply = api.post(&token, "/v1/sessions", &json!({ "id": id })).await;
        reply.problem(StatusCode::UNPROCESSABLE_ENTITY, "invalid_session_id");
    }
    api.get(&token, "/v1/sessions/has%20space")
        .await
        .problem(StatusCode::UNPROCESSABLE_ENTITY, "invalid_session_id");
    api.post(&token, "/v1/sessions", &json!({ "ttl": 60 }))
        .await
        .problem(StatusCode::UNPROCESSABLE_ENTITY, "validation_failed");
    api.post(
        &token,
        "/v1/sessions",
        &json!({ "persona": { "countries": ["Germany"] } }),
    )
    .await
    .problem(StatusCode::UNPROCESSABLE_ENTITY, "validation_failed");
    api.post(&token, "/v1/sessions", &json!({ "domain": "https://x/y" }))
        .await
        .problem(StatusCode::UNPROCESSABLE_ENTITY, "validation_failed");
    api.shut_down().await;
}

#[tokio::test]
async fn hints_and_a_domain_choose_a_new_sessions_persona_and_bind_an_open_one() {
    let rules = "defaults: { pacing: fast, active_hours: ignore }\n\
                 domains:\n  firefox-only.example: { engines: [firefox] }\n";
    let mut api = Api::start(2, 149, rules).await;
    let token = api.key(&[Scope::Sessions]).await;

    // Hints the pool satisfies.
    let reply = api
        .post(
            &token,
            "/v1/sessions",
            &json!({
                "id": "de",
                "persona": { "countries": ["AT", "DE"], "engines": ["chromium"] },
                "domain": "shop.kage.test",
            }),
        )
        .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());

    // Hints nobody satisfies: nothing is opened.
    for wanted in [
        json!({ "id": "fr", "persona": { "countries": ["FR"] } }),
        json!({ "id": "fr", "persona": { "engines": ["firefox"] } }),
        json!({ "id": "fr", "domain": "firefox-only.example" }),
    ] {
        api.post(&token, "/v1/sessions", &wanted)
            .await
            .problem(StatusCode::CONFLICT, "no_matching_persona");
    }
    api.get(&token, "/v1/sessions/fr")
        .await
        .problem(StatusCode::NOT_FOUND, "session_not_found");

    // Against a session that is open, a hint is a condition: the session
    // is not moved to a persona the request would rather have.
    let reply = api
        .post(
            &token,
            "/v1/sessions",
            &json!({ "id": "de", "persona": { "engines": ["firefox"] } }),
        )
        .await;
    let problem = reply.problem(StatusCode::CONFLICT, "session_persona_conflict");
    assert_eq!(problem["session_id"], "de");
    assert_eq!(problem["constraint"], "persona.engines");
    let reply = api
        .post(
            &token,
            "/v1/sessions",
            &json!({ "id": "de", "domain": "firefox-only.example" }),
        )
        .await;
    assert_eq!(
        reply.problem(StatusCode::CONFLICT, "session_persona_conflict")["constraint"],
        "policy.engines"
    );
    // It is still there, as it was.
    assert_eq!(
        api.get(&token, "/v1/sessions/de").await.status,
        StatusCode::OK
    );
    api.shut_down().await;
}

#[tokio::test]
async fn a_fetch_in_a_session_is_made_by_its_persona_and_never_opens_or_moves_one() {
    let mut api = Api::start(3, 149, FAST).await;
    let token = api.key(&[Scope::Fetch, Scope::Sessions]).await;
    let other = api.key(&[Scope::Fetch, Scope::Sessions]).await;
    serve(&api, "/a").await;
    serve(&api, "/b").await;
    serve(&api, "/c").await;

    // A fetch opens nothing.
    let fetch = |at: &str, session: &str, extra: Value| {
        let mut body = json!({ "url": Api::url(at), "level": 1, "session_id": session });
        for (name, value) in extra.as_object().cloned().unwrap_or_default() {
            body[name.as_str()] = value;
        }
        body
    };
    let reply = api
        .post(&token, "/v1/fetch", &fetch("/a", "visit", json!({})))
        .await;
    let problem = reply.problem(StatusCode::NOT_FOUND, "session_not_found");
    assert_eq!(problem["session_id"], "visit");
    assert!(api.lab.received("/a").await.is_empty());

    let opened = api
        .post(&token, "/v1/sessions", &json!({ "id": "visit" }))
        .await
        .json();
    let handle = opened["persona"]["id"].clone();

    // Every fetch of the session is the same persona's, with the same
    // identity on the wire.
    for at in ["/a", "/b", "/c"] {
        let reply = api
            .post(&token, "/v1/fetch", &fetch(at, "visit", json!({})))
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.json());
        let result = reply.json();
        assert_eq!(result["outcome"], "ok", "{result}");
        assert_eq!(result["session_id"], "visit");
        assert_eq!(result["persona"]["id"], handle);
        assert_eq!(result["attempts"].as_array().unwrap().len(), 1);
    }
    let through: Vec<usize> = api
        .lab
        .proxies
        .iter()
        .map(|proxy| proxy.plain().len())
        .collect();
    assert_eq!(through.iter().sum::<usize>(), 3);
    assert_eq!(through.iter().filter(|count| **count > 0).count(), 1);
    // The stored result names the session too.
    let used = api.get(&token, "/v1/sessions/visit").await.json();
    assert!(used["last_used_at"].as_str() >= opened["last_used_at"].as_str());

    // A constraint the session's persona fails is a conflict: nothing is
    // fetched, and the session stays where it is.
    let before = api.lab.received("/a").await.len();
    for (extra, constraint) in [
        (
            json!({ "persona": { "countries": ["FR"] } }),
            "request.persona.countries",
        ),
        (
            json!({ "persona": { "engines": ["firefox"] } }),
            "request.persona.engines",
        ),
    ] {
        let reply = api
            .post(&token, "/v1/fetch", &fetch("/a", "visit", extra))
            .await;
        let problem = reply.problem(StatusCode::CONFLICT, "session_persona_conflict");
        assert_eq!(problem["constraint"], constraint);
        assert_eq!(problem["session_id"], "visit");
        assert_eq!(problem["persona"], handle);
        assert_eq!(problem["engine"], "chromium");
        assert_eq!(problem["country"], "DE");
    }
    assert_eq!(api.lab.received("/a").await.len(), before);
    assert_eq!(
        api.get(&token, "/v1/sessions/visit").await.json()["persona"]["id"],
        handle
    );

    // Another key has no session under that id.
    api.post(&other, "/v1/fetch", &fetch("/a", "visit", json!({})))
        .await
        .problem(StatusCode::NOT_FOUND, "session_not_found");

    // A session that ended is not reopened by a fetch that still names it.
    assert_eq!(
        api.delete(&token, "/v1/sessions/visit").await.status,
        StatusCode::NO_CONTENT
    );
    api.post(&token, "/v1/fetch", &fetch("/a", "visit", json!({})))
        .await
        .problem(StatusCode::NOT_FOUND, "session_not_found");
    assert_eq!(api.lab.received("/a").await.len(), before);
    api.shut_down().await;
}

/// Opens a session of `token` under `id` for `host`.
async fn open(api: &Api, token: &str, id: &str, host: &str) -> common::Reply {
    let body = json!({ "id": id, "domain": host });
    api.post(token, "/v1/sessions", &body).await
}

/// F264: sessions hold every persona of the site, and level 0 needs an
/// address to leave by: the persona of one of the sessions is the site's
/// scout from then on, every key's fetches go on, and that one session is
/// told so.
#[tokio::test]
async fn a_site_whose_every_persona_is_in_a_session_takes_its_scout_from_one() {
    let mut api = Api::start(2, 149, FAST).await;
    let holder = api.key(&[Scope::Sessions, Scope::Fetch]).await;
    let other = api.key(&[Scope::Fetch]).await;
    serve(&api, "/a").await;
    for id in ["f1", "f2"] {
        open(&api, &holder, id, "free.kage.test").await;
    }
    let page = json!({ "url": Api::url("/a"), "level": 0 });
    let reply = api.post(&other, "/v1/fetch", &page).await;
    assert_eq!(reply.json()["outcome"], "ok", "{:?}", reply.json());
    let scout = scout_of_site(&api).await.unwrap();
    for id in ["f1", "f2"] {
        let reply = open(&api, &holder, id, "free.kage.test").await;
        if persona_of(&api, id).await == scout {
            let problem = reply.problem(StatusCode::CONFLICT, "session_persona_conflict");
            assert_eq!(problem["constraint"], "site.scout");
        } else {
            assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.json());
        }
    }
    api.shut_down().await;
}

/// F264: a key has at most `sessions.max_open_per_key` open sessions,
/// however many it opens at once. One that is open is never refused, and
/// one that ended makes room, also before the sweep removes it.
#[tokio::test]
async fn a_key_is_refused_a_session_past_its_open_ones() {
    let mut api = Api::start_with(2, 149, FAST, |config| {
        config.sessions.max_open_per_key = 3;
    })
    .await;
    let token = api.key(&[Scope::Sessions]).await;
    let other = api.key(&[Scope::Sessions]).await;
    let names: Vec<String> = (0..12).map(|number| format!("s{number}")).collect();
    // For no site: sessions of one site wait for one another anyway.
    let replies = futures_util::future::join_all(names.iter().map(|name| {
        let body = json!({ "id": name });
        let (api, token) = (&api, &token);
        async move { api.post(token, "/v1/sessions", &body).await }
    }))
    .await;
    let mut mine = Vec::new();
    for (name, reply) in names.iter().zip(&replies) {
        if reply.status == StatusCode::CREATED {
            mine.push(name.as_str());
            continue;
        }
        let problem = reply.problem(StatusCode::TOO_MANY_REQUESTS, "sessions_limited");
        assert_eq!(problem["open_sessions"], 3, "{problem}");
        assert_eq!(problem["max_open_sessions"], 3, "{problem}");
        assert_eq!(reply.headers["retry-after"], "60");
    }
    assert_eq!(mine.len(), 3, "{mine:?}");
    // Those it has are named as before, and another key has its own.
    for name in &mine {
        let again = open(&api, &token, name, "kage.test").await;
        assert_eq!(again.status, StatusCode::OK, "{:?}", again.json());
    }
    let others = open(&api, &other, "s0", "kage.test").await;
    assert_eq!(others.status, StatusCode::CREATED, "{:?}", others.json());
    // For a site it is refused the same.
    open(&api, &token, "more", "kage.test")
        .await
        .problem(StatusCode::TOO_MANY_REQUESTS, "sessions_limited");

    // One is ended by the caller, one expires and is not yet removed.
    let ended = api
        .delete(&token, &format!("/v1/sessions/{}", mine[0]))
        .await;
    assert_eq!(ended.status, StatusCode::NO_CONTENT);
    sqlx::query("UPDATE sessions SET expires_at = now() - interval '1 second' WHERE id = $1")
        .bind(mine[1])
        .execute(api.lab.store().pool())
        .await
        .unwrap();
    for name in ["n1", "n2"] {
        let opened = open(&api, &token, name, "kage.test").await;
        assert_eq!(opened.status, StatusCode::CREATED, "{:?}", opened.json());
    }
    open(&api, &token, "n3", "kage.test")
        .await
        .problem(StatusCode::TOO_MANY_REQUESTS, "sessions_limited");
    api.shut_down().await;
}

/// Review of #122: level 0 leaves by the scout's proxy where the pool has
/// no plain exit of its own, so one key's sessions on every persona closed
/// a site of the default policy to every key's level 0.
#[tokio::test]
async fn one_keys_sessions_never_close_a_sites_level_0() {
    let mut api = Api::start(3, 149, FAST).await;
    let holder = api.key(&[Scope::Sessions]).await;
    let other = api.key(&[Scope::Fetch]).await;
    serve(&api, "/a").await;
    for id in ["s1", "s2", "s3"] {
        let opened = open(&api, &holder, id, "kage.test").await;
        assert_eq!(opened.status, StatusCode::CREATED, "{:?}", opened.json());
    }
    // No session of such a site chooses a scout.
    assert_eq!(scout_of_site(&api).await, None);
    let page = json!({ "url": Api::url("/a"), "level": 0 });
    let reply = api.post(&other, "/v1/fetch", &page).await;
    assert_eq!(reply.json()["outcome"], "ok", "{:?}", reply.json());
    let scout = scout_of_site(&api).await.unwrap();
    let mut held = Vec::new();
    for id in ["s1", "s2", "s3"] {
        held.push(persona_of(&api, id).await);
    }
    assert!(held.contains(&scout));
    api.shut_down().await;
}

/// Makes the persona of the session `id` the scout of the lab's site once
/// a turn of it on the site was counted, as a choice that was made before
/// then does: it holds the site's choice meanwhile.
async fn choose_late(api: &Api, id: &str) {
    let scout = "INSERT INTO site_scouts (site, persona_id, since) VALUES ('kage.test', $1, now())";
    record_late(api, id, scout).await;
}

/// Writes `record` of the persona of the session `id`, as [`choose_late`].
async fn record_late(api: &Api, id: &str, record: &'static str) {
    let choosing = api.lab.pipeline.choosing_scouts("kage.test").await;
    let persona = persona_of(api, id).await;
    let pool = api.lab.store().pool();
    for _ in 0..600 {
        let counted: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM persona_domain_state \
                            WHERE persona_id = $1 AND domain = 'kage.test')",
        )
        .bind(persona)
        .fetch_one(pool)
        .await
        .unwrap();
        if counted {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    sqlx::query(record)
        .bind(persona)
        .execute(pool)
        .await
        .unwrap();
    drop(choosing);
}

/// F74: the address of a session's persona turns out to be one the site
/// knows as a plain exit while the fetch waits for its turn. Nothing was
/// asked, and the conflict names that and not a scout.
#[tokio::test]
async fn a_session_whose_address_is_found_to_be_a_plain_exits_meanwhile_is_told_so() {
    let mut api = Api::start(3, 149, FAST).await;
    let token = api.key(&[Scope::Fetch, Scope::Sessions]).await;
    serve(&api, "/a").await;
    open(&api, &token, "visit", "kage.test").await;
    let fetch = json!({ "url": Api::url("/a"), "level": 1, "session_id": "visit" });
    let (reply, ()) = tokio::join!(
        api.post(&token, "/v1/fetch", &fetch),
        record_late(
            &api,
            "visit",
            "INSERT INTO plain_exit_sites (site, proxy_id, exit_ip, since)
             SELECT 'kage.test', proxy_id, '', now() FROM personas WHERE id = $1",
        )
    );
    let problem = reply.problem(StatusCode::CONFLICT, "session_persona_conflict");
    assert_eq!(problem["constraint"], "egress.plain_exit");
    assert!(api.lab.received("/a").await.is_empty());
    api.shut_down().await;
}

/// Review of #122: a session's persona that becomes the site's scout while
/// its fetch waits for its turn is a conflict as one that is the scout
/// from the start, for a fetch and for a job's item, and nothing is asked
/// of the site.
#[tokio::test]
async fn a_session_whose_persona_becomes_the_scout_meanwhile_is_a_conflict() {
    let fetch = json!({ "url": Api::url("/a"), "level": 1, "session_id": "visit" });
    let mut api = Api::start(3, 149, FAST).await;
    let token = api.key(&[Scope::Fetch, Scope::Sessions]).await;
    serve(&api, "/a").await;
    open(&api, &token, "visit", "kage.test").await;
    let (reply, ()) = tokio::join!(
        api.post(&token, "/v1/fetch", &fetch),
        choose_late(&api, "visit")
    );
    let problem = reply.problem(StatusCode::CONFLICT, "session_persona_conflict");
    assert_eq!(problem["constraint"], "site.scout");
    assert_eq!(problem["session_id"], "visit");
    assert!(api.lab.received("/a").await.is_empty());
    api.shut_down().await;

    let mut api = Api::start(3, 149, FAST).await;
    let token = api.key(&[Scope::Fetch, Scope::Jobs, Scope::Sessions]).await;
    serve(&api, "/a").await;
    open(&api, &token, "visit", "kage.test").await;
    let job = json!({
        "type": "batch",
        "urls": [Api::url("/a")],
        "defaults": { "level": 1 },
        "session_id": "visit",
    });
    let accepted = api.post(&token, "/v1/jobs", &job).await;
    let id = accepted.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();
    choose_late(&api, "visit").await;
    let done = api
        .job_until(&token, &id, |job| job["state"] == "failed")
        .await;
    assert_eq!(done["state"], "failed", "{done}");
    let items = api.job_items(&token, &id).await;
    assert_eq!(items[0]["error"], "session_persona_conflict", "{items:?}");
    work.stop().await;
    assert!(api.lab.received("/a").await.is_empty());
    api.shut_down().await;
}

/// F74: a persona on an address the site knows as a plain exit reads
/// nothing of it (spec §25). No session for the site is pinned to it, an
/// open one that is fetches nothing there, `egress.plain_exit`.
#[tokio::test]
async fn no_session_reads_a_site_from_the_address_that_was_its_plain_exit() {
    let mut api = Api::start(2, 149, FAST).await;
    let token = api.key(&[Scope::Fetch, Scope::Jobs, Scope::Sessions]).await;
    serve(&api, "/a").await;
    let early = api
        .post(&token, "/v1/sessions", &json!({ "id": "early" }))
        .await;
    assert_eq!(early.status, StatusCode::CREATED, "{:?}", early.json());
    let former = persona_of(&api, "early").await;
    sqlx::query(
        "INSERT INTO plain_exit_sites (site, proxy_id, exit_ip, since)
         SELECT 'kage.test', proxy_id, '', now() FROM personas WHERE id = $1",
    )
    .bind(former)
    .execute(api.lab.store().pool())
    .await
    .unwrap();

    for (at, body) in [
        (
            "/v1/fetch",
            json!({ "url": Api::url("/a"), "level": 1, "session_id": "early" }),
        ),
        (
            "/v1/jobs",
            json!({
                "type": "batch",
                "urls": [Api::url("/a")],
                "defaults": { "level": 1 },
                "session_id": "early",
            }),
        ),
        (
            "/v1/sessions",
            json!({ "id": "early", "domain": "shop.kage.test" }),
        ),
    ] {
        let reply = api.post(&token, at, &body).await;
        let problem = reply.problem(StatusCode::CONFLICT, "session_persona_conflict");
        assert_eq!(problem["constraint"], "egress.plain_exit", "{at}");
    }
    // Led there by a page of another site: the same, and nothing is asked.
    for proxy in &api.lab.proxies {
        proxy.route("shop.other.test:80", *api.lab.site.address());
    }
    Mock::given(method("GET"))
        .and(path("/go"))
        .respond_with(ResponseTemplate::new(302).insert_header("location", Api::url("/a")))
        .mount(&api.lab.site)
        .await;
    let led = json!({
        "url": "http://shop.other.test/go", "level": 1, "session_id": "early",
    });
    let reply = api.post(&token, "/v1/fetch", &led).await;
    let problem = reply.problem(StatusCode::CONFLICT, "session_persona_conflict");
    assert_eq!(problem["constraint"], "egress.plain_exit");
    assert_eq!(api.lab.received("/go").await.len(), 1);
    assert!(api.lab.received("/a").await.is_empty());

    for id in ["s1", "s2", "s3"] {
        let session = json!({ "id": id, "domain": "www.kage.test" });
        let opened = api.post(&token, "/v1/sessions", &session).await;
        assert_eq!(opened.status, StatusCode::CREATED, "{:?}", opened.json());
        assert_ne!(persona_of(&api, id).await, former, "{id}");
    }
    let reply = api
        .post(
            &token,
            "/v1/fetch",
            &json!({ "url": Api::url("/a"), "level": 1, "session_id": "s1" }),
        )
        .await;
    assert_eq!(reply.json()["outcome"], "ok", "{:?}", reply.json());
    api.shut_down().await;
}

/// How long the page of [`a_page_keeps_the_session_it_is_read_in`] and its
/// neighbours takes, and the idle time of their sessions.
const LONG_PAGE: Duration = Duration::from_secs(6);
const IDLE: Duration = Duration::from_secs(3);

/// A server whose sessions end after [`IDLE`] without use, a key of it, and a
/// session `visit` in which `/long` is asked for, which takes [`LONG_PAGE`].
/// The fetch is under way in the task that is handed back.
async fn long_page(
    change: impl FnOnce(&mut Config),
) -> (Api, String, tokio::task::JoinHandle<common::Reply>) {
    let api = Api::start_with(1, 149, FAST, |config| {
        config.sessions.idle_ttl = HumanDuration::new(IDLE);
        change(config);
    })
    .await;
    let token = api.key(&[Scope::Fetch, Scope::Sessions, Scope::Jobs]).await;
    Mock::given(method("GET"))
        .and(path("/long"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/html; charset=utf-8")
                .set_body_string(article("A long page"))
                .set_delay(LONG_PAGE),
        )
        .mount(&api.lab.site)
        .await;
    open_visit(&api, &token).await;
    let body = json!({ "url": Api::url("/long"), "level": 1, "session_id": "visit" });
    let asked = common::request(Method::POST, "/v1/fetch", Some(&token), Some(&body));
    let router = api.router.clone();
    let fetch = tokio::spawn(async move { common::ask(&router, asked).await });
    let asked = async {
        while api.lab.received("/long").await.is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), asked)
        .await
        .expect("the page is asked for");
    (api, token, fetch)
}

async fn open_visit(api: &Api, token: &str) {
    let opened = api
        .post(token, "/v1/sessions", &json!({ "id": "visit" }))
        .await;
    assert_eq!(opened.status, StatusCode::CREATED, "{:?}", opened.json());
}

/// The session `visit` as the API shows it, `None` when it has ended.
async fn visit(api: &Api, token: &str) -> Option<Value> {
    let reply = api.get(token, "/v1/sessions/visit").await;
    (reply.status == StatusCode::OK).then(|| reply.json())
}

fn time(session: &Value, name: &str) -> Timestamp {
    session[name].as_str().unwrap().parse().unwrap()
}

/// F713: the idle time of a session ran from the beginning of a fetch, so a
/// page that took longer ended the session it was read in.
#[tokio::test]
async fn a_page_keeps_the_session_it_is_read_in() {
    let (mut api, token, fetch) = long_page(|_| {}).await;
    let asked = Timestamp::now();
    let reply = fetch.await.unwrap();
    assert_eq!(reply.json()["outcome"], "ok", "{:?}", reply.json());

    // Its idle time begins at the end of the page.
    let session = visit(&api, &token).await.expect("the session goes on");
    let used = time(&session, "last_used_at");
    let page_took = used.duration_since(asked);
    assert!(
        page_took > SignedDuration::from_secs(4),
        "{page_took}: {session}"
    );
    assert_eq!(
        time(&session, "expires_at"),
        used + SignedDuration::from_secs(3)
    );
    // And runs, once nothing is under way in it.
    tokio::time::sleep(IDLE + Duration::from_millis(500)).await;
    assert_eq!(visit(&api, &token).await, None);
    api.shut_down().await;
}

/// F713: it is the page that uses the session, and not the client's
/// connection nor the answer it waits for.
#[tokio::test]
async fn a_page_keeps_its_session_when_its_client_is_gone_or_was_answered_202() {
    // The client hangs up while the page is under way.
    let (mut api, token, fetch) = long_page(|_| {}).await;
    fetch.abort();
    tokio::time::sleep(IDLE + Duration::from_secs(1)).await;
    assert!(visit(&api, &token).await.is_some());
    tokio::time::sleep(LONG_PAGE + Duration::from_secs(1)).await;
    assert_eq!(visit(&api, &token).await, None);
    api.shut_down().await;

    // The fetch is carried on as a job.
    let (mut api, token, fetch) = long_page(|config| {
        config.scheduler.sync_wall_time = HumanDuration::new(Duration::from_millis(300));
    })
    .await;
    assert_eq!(fetch.await.unwrap().status, StatusCode::ACCEPTED);
    tokio::time::sleep(IDLE + Duration::from_secs(1)).await;
    assert!(visit(&api, &token).await.is_some());
    api.shut_down().await;
}

/// F713: what ends a session ends it while a page is under way too. The page
/// is read to its end, and brings nothing back.
#[tokio::test]
async fn a_page_under_way_brings_no_ended_session_back() {
    // `DELETE`, and a session that is opened under the id again: the page is
    // no use of that one.
    let (mut api, token, fetch) = long_page(|_| {}).await;
    let ended = api.delete(&token, "/v1/sessions/visit").await;
    assert_eq!(ended.status, StatusCode::NO_CONTENT);
    assert_eq!(visit(&api, &token).await, None);
    open_visit(&api, &token).await;
    let opened = visit(&api, &token).await.unwrap();
    tokio::time::sleep(IDLE / 2).await;
    assert_eq!(visit(&api, &token).await.as_ref(), Some(&opened));
    let reply = fetch.await.unwrap();
    assert_eq!(reply.json()["outcome"], "ok", "{:?}", reply.json());
    assert_eq!(visit(&api, &token).await, None);
    api.shut_down().await;

    // The longest life of a session, which no page is cut for.
    let (mut api, token, fetch) = long_page(|config| {
        config.sessions.max_lifetime = HumanDuration::new(Duration::from_secs(4));
    })
    .await;
    let reply = fetch.await.unwrap();
    assert_eq!(reply.json()["outcome"], "ok", "{:?}", reply.json());
    assert_eq!(reply.json()["attempts"].as_array().unwrap().len(), 1);
    assert_eq!(visit(&api, &token).await, None);
    api.shut_down().await;
}

/// Asks for a page in the session `visit`, whose persona waits `gap_ms` between
/// two pages, in a task of its own.
fn fetch_in_visit(
    api: &Api,
    token: &str,
    at: &str,
    gap_ms: u64,
) -> tokio::task::JoinHandle<common::Reply> {
    let body = json!({
        "url": Api::url(at), "level": 1, "session_id": "visit",
        "pacing": { "custom": {
            "gap_ms": { "dist": "uniform", "min": gap_ms, "max": gap_ms },
            "burst_pages": { "min": 50, "max": 50 },
            "burst_break_ms": { "dist": "uniform", "min": 0, "max": 0 },
            "daily_cap_per_persona_per_domain": 100_000,
            "domain_concurrency": 1,
            "domain_rpm": 1000,
        } },
    });
    let asked = common::request(Method::POST, "/v1/fetch", Some(token), Some(&body));
    let router = api.router.clone();
    tokio::spawn(async move { common::ask(&router, asked).await })
}

/// Waits for the request `query` finds, by its id.
async fn request_that(api: &Api, query: &'static str) -> uuid::Uuid {
    let found = async {
        loop {
            let id: Option<uuid::Uuid> = sqlx::query_scalar(query)
                .fetch_optional(api.lab.store().pool())
                .await
                .unwrap();
            if let Some(id) = id {
                return id;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), found)
        .await
        .expect("the fetch comes this far")
}

/// The answer to a fetch, which must not take the gap of a persona that is gone.
async fn answered(fetch: tokio::task::JoinHandle<common::Reply>) -> common::Reply {
    tokio::time::timeout(Duration::from_secs(10), fetch)
        .await
        .expect("the fetch is answered")
        .unwrap()
}

async fn retire_visitor(api: &Api, token: &str) {
    let persona = persona_of(api, "visit").await;
    let retire = format!("/v1/admin/personas/{persona}/retire");
    let retired = api.post(token, &retire, &json!({})).await;
    assert_eq!(retired.status, StatusCode::OK, "{:?}", retired.json());
}

const WAITING: &str = "SELECT id FROM requests WHERE finished_at IS NULL";

/// F711: a session ends as its persona is retired. A fetch that waits for its
/// turn in it then is told so, as one that comes later is, and not that Kage
/// has no persona. Nothing is asked of the site.
#[tokio::test]
async fn a_fetch_that_waits_in_a_session_is_told_that_its_persona_was_retired() {
    let mut api = Api::start(2, 149, FAST).await;
    let token = api
        .key(&[Scope::Fetch, Scope::Sessions, Scope::Admin])
        .await;
    serve(&api, "/a").await;
    serve(&api, "/b").await;
    open_visit(&api, &token).await;
    // The persona read a page a moment ago: the next waits for its gap.
    let first = answered(fetch_in_visit(&api, &token, "/a", 30_000)).await;
    assert_eq!(first.json()["outcome"], "ok", "{:?}", first.json());
    let waiting = fetch_in_visit(&api, &token, "/b", 30_000);
    let request = request_that(&api, WAITING).await;
    retire_visitor(&api, &token).await;

    let reply = answered(waiting).await;
    let problem = reply.problem(StatusCode::NOT_FOUND, "session_not_found");
    assert_eq!(problem["session_id"], "visit", "{problem}");
    // Its result says the same.
    let result = api.get(&token, &format!("/v1/results/{request}")).await;
    let result = result.json();
    assert_eq!(result["outcome"], "provider_error", "{result}");
    assert_eq!(result["reason"], "session_not_found", "{result}");
    assert_eq!(result["attempts"], json!([]), "{result}");
    assert!(api.lab.received("/b").await.is_empty());
    let later = answered(fetch_in_visit(&api, &token, "/b", 30_000)).await;
    later.problem(StatusCode::NOT_FOUND, "session_not_found");
    api.shut_down().await;
}

/// F711: what a site answered before the persona was retired is the answer,
/// though the retry it waited for is not made any more.
#[tokio::test]
async fn a_fetch_that_asked_before_its_persona_was_retired_keeps_what_it_got() {
    let mut api = Api::start(2, 149, FAST).await;
    let token = api
        .key(&[Scope::Fetch, Scope::Sessions, Scope::Admin])
        .await;
    Mock::given(method("GET"))
        .and(path("/down"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&api.lab.site)
        .await;
    open_visit(&api, &token).await;
    let fetch = fetch_in_visit(&api, &token, "/down", 30_000);
    let asked = "SELECT a.request_id FROM attempts a JOIN requests r ON r.id = a.request_id
         WHERE a.finished_at IS NOT NULL AND r.finished_at IS NULL";
    request_that(&api, asked).await;
    retire_visitor(&api, &token).await;

    let reply = answered(fetch).await;
    let result = reply.json();
    assert_eq!(reply.status, StatusCode::OK, "{result}");
    assert_eq!(result["outcome"], "provider_error", "{result}");
    assert_eq!(result["reason"], Value::Null, "{result}");
    assert_eq!(result["status"], 503, "{result}");
    assert_eq!(result["attempts"].as_array().unwrap().len(), 1, "{result}");
    assert_eq!(api.lab.received("/down").await.len(), 1);
    api.shut_down().await;
}

/// F711: `DELETE` ends a session and not its persona: a fetch that waits in it
/// is made all the same.
#[tokio::test]
async fn a_fetch_that_waits_as_its_session_is_deleted_is_made() {
    let mut api = Api::start(2, 149, FAST).await;
    let token = api.key(&[Scope::Fetch, Scope::Sessions]).await;
    serve(&api, "/a").await;
    serve(&api, "/b").await;
    open_visit(&api, &token).await;
    let first = answered(fetch_in_visit(&api, &token, "/a", 4_000)).await;
    assert_eq!(first.json()["outcome"], "ok", "{:?}", first.json());
    let waiting = fetch_in_visit(&api, &token, "/b", 4_000);
    request_that(&api, WAITING).await;
    let ended = api.delete(&token, "/v1/sessions/visit").await;
    assert_eq!(ended.status, StatusCode::NO_CONTENT);
    assert!(api.lab.received("/b").await.is_empty());

    let reply = answered(waiting).await;
    assert_eq!(reply.json()["outcome"], "ok", "{:?}", reply.json());
    assert_eq!(api.lab.received("/b").await.len(), 1);
    api.shut_down().await;
}
