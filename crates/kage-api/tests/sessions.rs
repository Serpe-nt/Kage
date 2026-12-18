//! Sessions through the API (spec §5, §16.3): opened by `POST
//! /v1/sessions` and by nothing else, pinned to one persona, a key's own.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::too_many_lines)]

mod common;

use axum::http::StatusCode;
use common::Api;
use common::sched::lab::{FAST, article};
use kage_core::domain::Scope;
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

/// The `robots.txt` scout of the lab's site, when it has one.
async fn scout_of_site(api: &Api) -> Option<uuid::Uuid> {
    sqlx::query_scalar("SELECT persona_id FROM site_scouts WHERE site = 'kage.test'")
        .fetch_optional(api.lab.store().pool())
        .await
        .unwrap()
}

/// QA round four's pool0-04: a session for a site was pinned to the
/// site's `robots.txt` scout and read the site as a person, from the
/// address its level 0 leaves by (spec §14, §25). A session for the
/// site is never pinned to its scout, and one whose persona is the
/// scout fetches nothing there: `409 session_persona_conflict`,
/// `robots.scout`, for a fetch and for a job.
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
    assert_eq!(problem["constraint"], "robots.scout");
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
    assert_eq!(problem["constraint"], "robots.scout");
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
        "robots.scout"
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
/// nothing more of the site (`robots.scout`). The session records its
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
