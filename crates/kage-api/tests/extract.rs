//! Extraction, sitemaps and the response cache through the API (spec
//! §14, §15): the router of `kage serve` over the scheduler's lab, with
//! the job worker running as `kage serve` runs it. The site is shown to
//! the browsers by the mock sidecar, which records every navigation it
//! was asked for and by which persona's window.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

mod common;

use std::collections::BTreeSet;
use std::time::Duration;

use axum::http::StatusCode;
use common::{Api, ROOMY};
use kage_core::config::Config;
use kage_core::domain::{ContentHash, KeyLimits, Scope};
use kage_core::duration::HumanDuration;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

/// A persona may leave a page after half a second.
const BROWSER_FAST: &str =
    "defaults: { pacing: fast, active_hours: ignore, min_dwell: 500ms }\ndomains: {}\n";

/// A worker that looks often: a test does not wait seconds for it.
fn quick(config: &mut Config) {
    config.jobs.poll_interval = HumanDuration::new(Duration::from_millis(50));
    config.jobs.lease = HumanDuration::new(Duration::from_secs(3));
}

/// An article of the site: a menu, a heading, 240 words and two links.
fn article(title: &str, links: &[&str]) -> String {
    let words = (0..240)
        .map(|n| format!("{}{n}", title.to_lowercase().replace(' ', "")))
        .collect::<Vec<_>>()
        .join(" ");
    let links = links
        .iter()
        .map(|href| format!("<p>See <a href=\"{href}\">the page at {href}</a>.</p>"))
        .collect::<Vec<_>>()
        .concat();
    format!(
        "<!DOCTYPE html><html lang=\"en\"><head><title>{title}</title>\
         <meta name=\"description\" content=\"About {title}.\">\
         <meta property=\"og:title\" content=\"{title}, shared\">\
         <script type=\"application/ld+json\">{{\"@type\":\"Article\",\
         \"datePublished\":\"2026-10-01T08:00:00+02:00\"}}</script></head>\
         <body><nav><a href=\"/\">Home</a></nav>\
         <article><h1>{title}</h1><p>{words}</p>{links}</article>\
         <footer>Imprint</footer></body></html>"
    )
}

/// Shows a page of the site to the lab's browsers.
fn show(api: &Api, path: &str, html: &str, links: &[&str]) {
    let seen: Vec<Value> = links
        .iter()
        .map(|href| {
            json!({
                "url": Api::url(href), "text": format!("the page at {href}"), "rel": [],
                "visible": true, "furniture": false,
            })
        })
        .collect();
    api.lab.chromium.with(|sidecar| {
        sidecar.pages.insert(
            Api::url(path),
            json!({ "title": path, "dom_html": html, "links": seen }),
        );
    });
}

/// Shows a file of the site as a browser brings one back: the body as the
/// server sent it.
fn show_file(api: &Api, path: &str, body: &str) {
    api.lab.chromium.with(|sidecar| {
        sidecar.pages.insert(
            Api::url(path),
            json!({
                "title": "",
                "headers": [{ "name": "content-type", "value": "text/plain" }],
                "dom_html": format!("<html><head></head><body><pre>{body}</pre></body></html>"),
                "raw_body": {
                    "data": body, "encoding": "utf8", "bytes": body.len(), "truncated": false,
                },
            }),
        );
    });
}

/// A sitemap of these addresses.
fn urlset(urls: &[String]) -> String {
    let urls: Vec<String> = urls
        .iter()
        .map(|url| format!("<url><loc>{url}</loc></url>"))
        .collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
         <urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">{}</urlset>",
        urls.concat()
    )
}

/// Every navigation the browsers were asked for so far: the path and the
/// window (one per persona) that made it.
fn navigated(api: &Api) -> Vec<(String, String)> {
    api.lab.chromium.with(|sidecar| {
        sidecar
            .navigated
            .iter()
            .map(|asked| {
                (
                    asked["url"]
                        .as_str()
                        .unwrap()
                        .trim_start_matches(&Api::url(""))
                        .to_owned(),
                    asked["context_id"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    })
}

fn paths(api: &Api) -> Vec<String> {
    navigated(api).into_iter().map(|(path, _)| path).collect()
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

#[tokio::test]
async fn a_fetch_returns_what_the_page_says_and_the_cache_answers_the_second_time() {
    let mut api = Api::start(2, 155, BROWSER_FAST).await;
    // One page a day: what the cache answers is no page of the budget.
    let limits = KeyLimits {
        daily_page_budget: Some(1),
        ..ROOMY
    };
    let (_, token) = api.key_with(&[Scope::Fetch], limits).await;
    let other = api.key(&[Scope::Fetch]).await;
    show(
        &api,
        "/budget",
        &article("The budget", &["/plan", "http://elsewhere.test/x"]),
        &[],
    );
    let asking = json!({
        "url": Api::url("/budget"),
        "level": 3,
        "include": ["dom", "headers", "extract"],
        "behavior": { "scroll_depth": 0, "dwell_ms": 1000 },
        "cache_ttl_s": 600,
    });

    let reply = api.post(&token, "/v1/fetch", &asking).await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.json());
    let first = reply.json();
    assert_eq!(first["outcome"], "ok");
    assert_eq!(
        (&first["cached"], &first["cached_at"]),
        (&json!(false), &Value::Null)
    );
    let extract = &first["extract"];
    assert_eq!(extract["title"], "The budget");
    assert_eq!(extract["description"], "About The budget.");
    assert_eq!(extract["lang"], "en");
    assert_eq!(extract["published_at"], "2026-10-01T06:00:00Z");
    assert_eq!(
        extract["opengraph"]["og:title"],
        json!(["The budget, shared"])
    );
    assert_eq!(extract["jsonld"][0]["@type"], "Article");
    assert_eq!(
        extract["headings"],
        json!([{ "level": 1, "text": "The budget", "id": null }])
    );
    assert_eq!(extract["thin_content"], false);
    assert!(extract["word_count"].as_u64().unwrap() > 240);
    let text = extract["text"].as_str().unwrap();
    assert!(text.contains("thebudget239") && !text.contains("Imprint"));
    assert!(
        extract["markdown"]
            .as_str()
            .unwrap()
            .contains(&format!("[the page at /plan]({})", Api::url("/plan")))
    );
    let links = extract["links"].as_array().unwrap();
    let leaving = links
        .iter()
        .find(|link| link["url"] == "http://elsewhere.test/x")
        .unwrap();
    assert_eq!(leaving["same_site"], false);
    assert!(
        links
            .iter()
            .any(|link| link["url"] == Api::url("/plan") && link["same_site"] == true)
    );
    assert_eq!(paths(&api), ["/budget"]);

    // The same request again: nothing is asked of the site, though the
    // key's day is used up. The answer is a result of its own that says
    // where its page came from, with what the first one returned.
    let reply = api.post(&token, "/v1/fetch", &asking).await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.json());
    let second = reply.json();
    assert_eq!(paths(&api), ["/budget"]);
    assert_ne!(second["id"], first["id"]);
    assert_eq!(second["cached"], true);
    assert_eq!(second["cached_at"], first["created_at"]);
    assert_eq!(second["attempts"], json!([]));
    assert_eq!(second["outcome"], "ok");
    assert_eq!(second["status"], 200);
    for same in [
        "extract",
        "dom_html",
        "headers",
        "final_url",
        "persona",
        // The page is the one the first visit got: what the persona did
        // on it and what a capture fired there are that visit's.
        "behavior",
        "side_effects",
    ] {
        assert_eq!(second[same], first[same], "{same}");
    }
    assert!(first["behavior"]["dwell_ms"].is_u64(), "{first}");
    // The pacing is the request's own: it waited for nobody.
    assert_eq!(second["pacing"]["applied"], first["pacing"]["applied"]);
    assert_eq!(second["pacing"]["waited_ms"], 0);
    assert!(
        second["dom_html"]
            .as_str()
            .unwrap()
            .contains("<h1>The budget</h1>")
    );
    // Its document is a reference of its own to what is stored once.
    assert_ne!(
        second["artifacts"]["dom_html"],
        first["artifacts"]["dom_html"]
    );
    let found = api
        .get(
            &token,
            &format!("/v1/results/{}", second["id"].as_str().unwrap()),
        )
        .await;
    assert_eq!(found.status, StatusCode::OK);
    assert_eq!(found.json()["cached"], true);
    assert_eq!(found.json()["extract"], first["extract"]);
    // Read again, the answer from the cache says what it said.
    for same in ["pacing", "behavior", "side_effects", "console"] {
        assert_eq!(found.json()[same], second[same], "{same}");
    }
    let artifact = api
        .get(
            &token,
            &format!(
                "/v1/artifacts/{}",
                second["artifacts"]["dom_html"].as_str().unwrap()
            ),
        )
        .await;
    assert_eq!(artifact.status, StatusCode::OK);
    assert!(String::from_utf8_lossy(&artifact.body).contains("<h1>The budget</h1>"));
    assert_eq!(count(&api, "response_cache").await, 1);

    // Another include set is another request: a visit, and this key has
    // no page left today.
    let mut fewer = asking.clone();
    fewer["include"] = json!(["dom", "headers"]);
    let refused = api.post(&token, "/v1/fetch", &fewer).await;
    refused.problem(StatusCode::TOO_MANY_REQUESTS, "budget_exhausted");
    // And another key has entries of its own: its request is a visit, and
    // fills them.
    let theirs = api.post(&other, "/v1/fetch", &asking).await.json();
    assert_eq!(theirs["cached"], false);
    assert_eq!(paths(&api), ["/budget", "/budget"]);
    let again = api.post(&other, "/v1/fetch", &asking).await.json();
    assert_eq!(again["cached"], true);
    assert_eq!(paths(&api).len(), 2);
    assert_eq!(count(&api, "response_cache").await, 2);
    // A different include set misses for it too, and is a visit.
    let visit = api.post(&other, "/v1/fetch", &fewer).await.json();
    assert_eq!(
        (&visit["cached"], &visit["extract"]),
        (&json!(false), &Value::Null)
    );
    assert_eq!(paths(&api).len(), 3);
    // A request that accepts nothing older than no time at all is one too.
    let mut never = asking.clone();
    never["cache_ttl_s"] = json!(0);
    assert_eq!(
        api.post(&other, "/v1/fetch", &never).await.json()["cached"],
        false
    );
    assert_eq!(paths(&api).len(), 4);

    // What the site's results may not be served for is refused, not cut.
    let mut long = asking.clone();
    long["cache_ttl_s"] = json!(86_401);
    let problem = api
        .post(&other, "/v1/fetch", &long)
        .await
        .problem(StatusCode::UNPROCESSABLE_ENTITY, "cache_ttl_too_long");
    assert_eq!(problem["maximum_s"], 86_400);
    assert_eq!(paths(&api).len(), 4);
    api.shut_down().await;
}

/// F562: a site's cache may serve every key, and what a script of the page
/// was answered is then named by an artifact of whoever asked.
#[tokio::test]
async fn an_answer_from_the_cache_names_what_scripts_were_answered_by_its_own() {
    let host = Api::url("/");
    let host = host.trim_start_matches("http://").trim_end_matches('/');
    let shared = BROWSER_FAST.replace(
        "domains: {}",
        &format!("domains:\n  {host}:\n    cache: {{ shared: true }}"),
    );
    let mut api = Api::start(2, 155, &shared).await;
    let token = api.key(&[Scope::Fetch]).await;
    let other = api.key(&[Scope::Fetch]).await;
    api.lab.chromium.with(|sidecar| {
        sidecar.pages.insert(
            Api::url("/map"),
            json!({
                "title": "The map",
                "dom_html": article("The map", &[]),
                "xhr": [{
                    "url": Api::url("/tile"), "method": "GET", "kind": "fetch", "status": 200,
                    "content_type": "application/octet-stream",
                    // No text, so it is an artifact whatever its size.
                    "body": { "bytes": 4, "truncated": false, "encoding": "base64", "data": "AAH/ww==" },
                }],
                "xhr_dropped": 1,
            }),
        );
    });
    let asking = json!({
        "url": Api::url("/map"), "level": 3, "include": ["dom", "xhr"], "cache_ttl_s": 600,
    });
    let body_of = |result: &Value| {
        let xhr = &result["xhr"];
        assert_eq!(xhr["dropped"], 1, "{result}");
        let body = xhr["responses"][0]["body_artifact"].as_str();
        format!("/v1/artifacts/{}", body.expect("a body of its own"))
    };

    let first = api.post(&token, "/v1/fetch", &asking).await.json();
    assert_eq!(first["cached"], false, "{first}");
    let hit = api.post(&other, "/v1/fetch", &asking).await.json();
    assert_eq!(hit["cached"], true, "{hit}");
    assert_eq!(paths(&api), ["/map"]);

    let (visit, own) = (body_of(&first), body_of(&hit));
    assert_ne!(own, visit);
    let read = api.get(&other, &own).await;
    assert_eq!(read.status, StatusCode::OK);
    assert_eq!(&read.body[..], [0, 1, 0xff, 0xc3]);
    // Read again, the result says the same; the visit's stays its key's.
    let id = hit["id"].as_str().unwrap();
    let again = api.get(&other, &format!("/v1/results/{id}")).await.json();
    assert_eq!(body_of(&again), own);
    api.get(&other, &visit)
        .await
        .problem(StatusCode::NOT_FOUND, "artifact_not_found");
    // One row for each body of each result: the document and the answer.
    assert_eq!(count(&api, "artifacts").await, 4);
    api.shut_down().await;
}

#[tokio::test]
async fn the_operator_gives_a_site_another_scout_and_the_trail_says_so() {
    let mut api = Api::start_with(3, 155, BROWSER_FAST, quick).await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let admin = api.key(&[Scope::Admin]).await;
    show_file(&api, "/sitemap.xml", &urlset(&[Api::url("/open")]));
    show(&api, "/open", &article("Open", &[]), &[]);
    let crawl = json!({
        "type": "crawl",
        "seeds": [Api::url("/open")],
        "use_sitemaps": true,
        "defaults": { "level": 3, "behavior": { "scroll_depth": 0, "dwell_ms": 1000 } },
    });
    let reply = api.post(&token, "/v1/jobs", &crawl).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    work.stop().await;
    let scout_row = || async {
        sqlx::query_scalar::<_, uuid::Uuid>(
            "SELECT persona_id FROM site_scouts WHERE site = 'kage.test'",
        )
        .fetch_one(api.lab.store().pool())
        .await
        .unwrap()
        .to_string()
    };
    let first = scout_row().await;
    // Who asked a host of the site: the scout for the sitemap, the reader
    // for the page.
    let asked: Vec<String> = sqlx::query_scalar::<_, uuid::Uuid>(
        "SELECT persona_id FROM persona_domain_state WHERE last_request_at IS NOT NULL",
    )
    .fetch_all(api.lab.store().pool())
    .await
    .unwrap()
    .iter()
    .map(ToString::to_string)
    .collect();
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert!(asked.contains(&first));

    // Named by any of its hosts, the site gets a scout that is neither the
    // one it had nor its reader.
    let reply = api
        .post(&admin, "/v1/admin/sites/Shop.Kage.Test/scout", &json!({}))
        .await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.json());
    let changed = reply.json();
    assert_eq!(changed["site"], "kage.test");
    assert_eq!(changed["previous"], first.as_str());
    let second = changed["scout"].as_str().unwrap().to_owned();
    assert!(!asked.contains(&second), "{second} asked the site before");
    assert_eq!(scout_row().await, second);

    // Nobody else may ask now: the one before asked the site and reads it
    // like anybody, and the third read it. The site keeps its scout.
    let problem = api
        .post(&admin, "/v1/admin/sites/kage.test/scout", &json!({}))
        .await
        .problem(StatusCode::CONFLICT, "no_matching_persona");
    assert!(
        problem["detail"]
            .as_str()
            .unwrap()
            .contains("keeps the scout")
    );
    assert_eq!(scout_row().await, second);
    // What is no host name names no site, as at the policy preview (F136,
    // QA round three api-03): a wildcard was the site under it, and a
    // label over 63 characters a site of its own.
    let long = format!("{}.test", "a".repeat(70));
    for named in ["a%20b", "*.kage.test", "x..kage.test", long.as_str()] {
        let problem = api
            .post(
                &admin,
                &format!("/v1/admin/sites/{named}/scout"),
                &json!({}),
            )
            .await
            .problem(StatusCode::UNPROCESSABLE_ENTITY, "validation_failed");
        assert_eq!(problem["field"], "site", "{named}");
    }
    assert_eq!(scout_row().await, second);
    // Only an admin key may.
    api.post(&token, "/v1/admin/sites/kage.test/scout", &json!({}))
        .await
        .problem(StatusCode::FORBIDDEN, "scope_missing");

    let reply = api.get(&admin, "/v1/admin/audit?limit=20").await;
    let events = reply.json()["events"].as_array().unwrap().clone();
    let scouted: Vec<&Value> = events
        .iter()
        .filter(|event| event["action"] == "admin.site.scout")
        .collect();
    assert_eq!(scouted.len(), 7, "{events:?}");
    // Newest first; a call that was refused still names what it was
    // aimed at, as the path said it.
    let said: Vec<(&str, &str, &Value)> = scouted
        .iter()
        .map(|event| {
            (
                event["outcome"].as_str().unwrap(),
                // A target longer than an id is not kept.
                event["target"].as_str().unwrap_or(""),
                &event["details"]["code"],
            )
        })
        .collect();
    assert_eq!(
        said,
        [
            ("denied", "kage.test", &json!("scope_missing")),
            ("failure", "", &json!("validation_failed")),
            ("failure", "x..kage.test", &json!("validation_failed")),
            ("failure", "*.kage.test", &json!("validation_failed")),
            ("failure", "a%20b", &json!("validation_failed")),
            ("failure", "kage.test", &json!("no_matching_persona")),
            ("success", "kage.test", &Value::Null),
        ]
    );
    assert_eq!(scouted[6]["details"]["result"]["scout"], second.as_str());
    assert_eq!(scouted[6]["details"]["result"]["previous"], first.as_str());
    api.shut_down().await;
}

/// The sitemap is read by the site's scout, before the first page and by
/// nobody that reads one; what a crawl read is there for a fetch.
#[tokio::test]
async fn a_crawls_scout_reads_the_sitemap_and_its_reader_the_pages() {
    let mut api = Api::start_with(3, 155, BROWSER_FAST, quick).await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl, Scope::Fetch]).await;
    show_file(&api, "/sitemap.xml", &urlset(&[Api::url("/only")]));
    show(&api, "/", &article("Home", &["/about"]), &["/about"]);
    show(&api, "/about", &article("About", &[]), &[]);
    show(&api, "/only", &article("Only", &[]), &[]);

    let body = json!({
        "type": "crawl",
        "seeds": [Api::url("/")],
        "use_sitemaps": true,
        "max_depth": 2,
        "defaults": {
            "level": 3,
            "include": ["dom", "headers", "extract"],
            "extract": { "markdown": false },
            "behavior": { "scroll_depth": 0, "dwell_ms": 1000 },
            "cache_ttl_s": 600,
        },
    });
    let reply = api.post(&token, "/v1/jobs", &body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");

    let asked = navigated(&api);
    assert_eq!(asked[0].0, "/sitemap.xml", "{asked:?}");
    let mut pages: Vec<&str> = asked[1..].iter().map(|(path, _)| path.as_str()).collect();
    pages.sort_unstable();
    assert_eq!(pages, ["/", "/about", "/only"]);
    assert_eq!(
        done["crawl"]["sitemaps"],
        json!([
            { "site": "kage.test", "url": Api::url("/sitemap.xml"), "state": "read", "urls": 1 },
        ])
    );
    assert_eq!(done["items"]["total"], 3);
    // The scout typed the address, wants the file as it was sent, and read
    // no page.
    let file = api
        .lab
        .chromium
        .with(|sidecar| sidecar.navigated[0].clone());
    assert_eq!(file["behavior"].get("entry"), None);
    assert_eq!(file["capture"]["raw"], true);
    let scout = asked[0].1.clone();
    assert!(
        asked[1..].iter().all(|(_, window)| *window != scout),
        "{asked:?}"
    );
    assert_eq!(count(&api, "site_scouts").await, 1);

    // Every page's result has what was extracted from it.
    let items = api.job_items(&token, &id).await;
    assert_eq!(items.len(), 3);
    for item in &items {
        let result = api
            .get(
                &token,
                &format!("/v1/results/{}", item["request_id"].as_str().unwrap()),
            )
            .await
            .json();
        assert_eq!(result["cached"], false);
        assert_eq!(result["extract"]["thin_content"], false);
        assert_eq!(result["extract"]["markdown"], Value::Null);
        assert!(result["extract"]["links"].is_array());
    }

    // What the crawl read is there for a fetch that asks for the same;
    // a second crawl visits every page again.
    let before = navigated(&api).len();
    let fetched = api
        .post(
            &token,
            "/v1/fetch",
            &json!({
                "url": Api::url("/about"),
                "level": 3,
                "include": ["dom", "headers", "extract"],
                "extract": { "markdown": false },
                "behavior": { "scroll_depth": 0, "dwell_ms": 1000 },
                "cache_ttl_s": 600,
            }),
        )
        .await
        .json();
    assert_eq!(fetched["cached"], true, "{fetched}");
    assert_eq!(fetched["extract"]["title"], "About");
    assert_eq!(navigated(&api).len(), before);
    let reply = api.post(&token, "/v1/jobs", &body).await;
    let again = reply.json()["id"].as_str().unwrap().to_owned();
    let done = api.job_until(&token, &again, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    let asked = navigated(&api);
    let mut later: Vec<&str> = asked[before..]
        .iter()
        .map(|(path, _)| path.as_str())
        .collect();
    later.sort_unstable();
    assert_eq!(later, ["/", "/about", "/only", "/sitemap.xml"]);
    // By the same scout.
    let sitemap_scouts: BTreeSet<&str> = asked
        .iter()
        .filter(|(path, _)| path == "/sitemap.xml")
        .map(|(_, window)| window.as_str())
        .collect();
    assert_eq!(sitemap_scouts, BTreeSet::from([scout.as_str()]));
    work.stop().await;
    api.shut_down().await;
}

/// A crawl reads the sitemap it names, by the scout as any other, and does
/// not look for one at `/sitemap.xml` unless it is told to; with both, the
/// named one is first.
#[tokio::test]
async fn a_crawl_reads_the_sitemap_it_names() {
    let mut api = Api::start_with(3, 155, BROWSER_FAST, quick).await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    show_file(&api, "/maps/own.xml", &urlset(&[Api::url("/named")]));
    show_file(&api, "/sitemap.xml", &urlset(&[Api::url("/guessed")]));
    for path in ["/", "/named", "/guessed"] {
        show(&api, path, &article(&format!("Page {path}"), &[]), &[]);
    }
    let work = api.work();
    let named = json!({
        "site": "kage.test", "url": Api::url("/maps/own.xml"), "state": "read", "urls": 1,
    });
    let guessed = json!({
        "site": "kage.test", "url": Api::url("/sitemap.xml"), "state": "read", "urls": 1,
    });
    for (both, files, asked, read) in [
        (
            false,
            json!([named]),
            &["/maps/own.xml"][..],
            &["/", "/named"][..],
        ),
        (
            true,
            json!([named, guessed]),
            &["/maps/own.xml", "/sitemap.xml"][..],
            &["/", "/guessed", "/named"][..],
        ),
    ] {
        let before = navigated(&api).len();
        let body = json!({
            "type": "crawl", "seeds": [Api::url("/")],
            "sitemaps": [Api::url("/maps/own.xml")], "use_sitemaps": both,
            "defaults": {
                "level": 3, "include": ["dom"],
                "behavior": { "scroll_depth": 0, "dwell_ms": 1000 },
            },
        });
        let reply = api.post(&token, "/v1/jobs", &body).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
        let id = reply.json()["id"].as_str().unwrap().to_owned();
        let done = api.job_until(&token, &id, ended).await;
        assert_eq!(done["state"], "succeeded", "{done}");
        assert_eq!(done["crawl"]["sitemaps"], files);
        let seen = navigated(&api)[before..].to_vec();
        let (first, pages) = seen.split_at(asked.len());
        let first: Vec<&str> = first.iter().map(|(path, _)| path.as_str()).collect();
        assert_eq!(first, asked);
        let mut paths: Vec<&str> = pages.iter().map(|(path, _)| path.as_str()).collect();
        paths.sort_unstable();
        assert_eq!(paths, read);
        let scout = &seen[0].1;
        assert!(pages.iter().all(|(_, window)| window != scout), "{seen:?}");
    }
    // One the guard denies refuses the crawl.
    let refused = json!({
        "type": "crawl", "seeds": [Api::url("/")],
        "sitemaps": ["http://169.254.169.254/sitemap.xml"], "defaults": { "level": 3 },
    });
    let reply = api.post(&token, "/v1/jobs", &refused).await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(reply.json()["code"], "ssrf_denied");
    assert_eq!(reply.json()["field"], "sitemaps");
    work.stop().await;
    api.shut_down().await;
}

#[tokio::test]
async fn the_items_of_a_batch_are_answered_from_the_cache_and_a_flow_extracts_what_it_captures() {
    let mut api = Api::start_with(2, 155, BROWSER_FAST, quick).await;
    let token = api.key(&[Scope::Jobs, Scope::Fetch]).await;
    show(&api, "/a", &article("Page A", &[]), &[]);
    show(&api, "/b", &article("Page B", &[]), &[]);
    let batch = json!({
        "type": "batch",
        "urls": [Api::url("/a"), Api::url("/b")],
        "defaults": {
            "level": 3,
            "include": ["extract"],
            "behavior": { "scroll_depth": 0, "dwell_ms": 1000 },
            "cache_ttl_s": 600,
        },
    });
    let work = api.work();
    let result_of = |item: &Value| format!("/v1/results/{}", item["request_id"].as_str().unwrap());

    let reply = api.post(&token, "/v1/jobs", &batch).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let first = reply.json()["id"].as_str().unwrap().to_owned();
    let done = api.job_until(&token, &first, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(paths(&api).len(), 2);
    for item in api.job_items(&token, &first).await {
        let result = api.get(&token, &result_of(&item)).await.json();
        assert_eq!(result["cached"], false);
        assert!(
            result["extract"]["title"]
                .as_str()
                .unwrap()
                .starts_with("Page ")
        );
        // Only the extraction was asked for: no document is returned.
        assert_eq!(result["dom_html"], Value::Null);
    }

    // The same batch again: both items are answered from the cache, and
    // nothing is asked of the site.
    let reply = api.post(&token, "/v1/jobs", &batch).await;
    let second = reply.json()["id"].as_str().unwrap().to_owned();
    let done = api.job_until(&token, &second, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(paths(&api).len(), 2);
    for item in api.job_items(&token, &second).await {
        assert_eq!(item["state"], "succeeded");
        let result = api.get(&token, &result_of(&item)).await.json();
        assert_eq!(result["cached"], true);
        assert_eq!(result["attempts"], json!([]));
        assert!(
            result["extract"]["title"]
                .as_str()
                .unwrap()
                .starts_with("Page ")
        );
    }

    // A flow's capture is extracted where the step asks for it, from the
    // page as it was at that point.
    api.lab.chromium.with(|sidecar| {
        sidecar.pages.insert(
            Api::url("/a"),
            json!({ "title": "Page A", "dom_html": article("Page A", &[]) }),
        );
    });
    let flow = json!({
        "type": "flow",
        "level": 3,
        "actions": [
            { "action": "goto", "url": Api::url("/a") },
            { "action": "extract", "include": ["extract"], "extract": { "links": false } },
        ],
        "include": ["extract"],
    });
    let reply = api.post(&token, "/v1/jobs", &flow).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    let items = api.job_items(&token, &id).await;
    let captured = api.get(&token, &result_of(&items[1])).await.json();
    assert_eq!(captured["extract"]["title"], "Page A");
    assert_eq!(captured["extract"]["links"], Value::Null);
    assert!(captured["extract"]["markdown"].is_string());
    assert_eq!(captured["cached"], false);
    work.stop().await;
    api.shut_down().await;
}

/// Serves a file to the http path: the bytes as the site sends them, with
/// `content_type`.
async fn serve(api: &Api, at: &str, content_type: &str, body: impl Into<Vec<u8>>) {
    Mock::given(method("GET"))
        .and(path(at))
        .respond_with(ResponseTemplate::new(200).set_body_raw(body.into(), content_type))
        .mount(&api.lab.site)
        .await;
}

/// F673: with a store that takes nothing, what could not be stored is named
/// in `missing`, for a fetch, a page of a job and a flow's capture, and the
/// page is not served from the cache without it, also once there is room.
#[tokio::test]
async fn what_could_not_be_stored_is_named_and_never_served_from_the_cache() {
    let mut api = Api::start_with(3, 155, BROWSER_FAST, quick).await;
    let token = api.key(&[Scope::Jobs, Scope::Fetch]).await;
    let dir = api.lab.config.artifacts.dir.clone();
    let shot = b"RIFF\x10\x00\x00\x00WEBPVP8 not really a picture";
    std::fs::create_dir_all(dir.join("sidecar/ctx")).unwrap();
    std::fs::write(dir.join("sidecar/ctx/shot.webp"), shot).unwrap();
    api.lab.chromium.with(|sidecar| {
        sidecar.pages.insert(
            Api::url("/shop"),
            json!({
                "title": "The shop",
                "dom_html": article("The shop", &[]),
                "xhr": [{
                    "url": Api::url("/tile"), "method": "GET", "kind": "fetch", "status": 200,
                    "content_type": "application/octet-stream",
                    "body": { "bytes": 4, "truncated": false, "encoding": "base64", "data": "AAH/ww==" },
                }],
                "screenshot": {
                    "path": "sidecar/ctx/shot.webp",
                    "bytes": shot.len(),
                    "sha256": ContentHash::from_digest(Sha256::digest(shot).into()).as_str(),
                    "content_type": "image/webp",
                },
            }),
        );
    });
    serve(
        &api,
        "/table.bin",
        "application/octet-stream",
        vec![0, 1, 0xff],
    )
    .await;
    // A plain file where each folder of the store goes: nobody can write
    // there, root included.
    let folders: Vec<_> = (0..=255_u8)
        .map(|first| dir.join(format!("{first:02x}")))
        .collect();
    for folder in &folders {
        std::fs::write(folder, "").unwrap();
    }
    let lacks = |parts: &[&str]| -> Value {
        parts
            .iter()
            .map(|what| json!({ "what": what, "reason": "not_kept" }))
            .collect()
    };
    let stored = async |id: &Value| {
        let path = format!("/v1/results/{}", id.as_str().unwrap());
        api.get(&token, &path).await.json()
    };

    let asking = json!({
        "url": Api::url("/shop"), "level": 3, "include": ["dom", "xhr", "screenshot"],
        "cache_ttl_s": 600,
    });
    let first = api.post(&token, "/v1/fetch", &asking).await.json();
    assert_eq!(first["outcome"], "ok", "{first}");
    assert_eq!(first["artifacts"], json!({}));
    // The answer has the document still, the stored result does not.
    assert!(first["dom_html"].is_string(), "{first}");
    assert_eq!(first["missing"], lacks(&["screenshot", "xhr"]), "{first}");
    let later = stored(&first["id"]).await;
    assert_eq!(later["outcome"], "ok", "{later}");
    assert_eq!(later["dom_html"], Value::Null);
    assert_eq!(later["missing"], lacks(&["dom_html", "screenshot", "xhr"]));

    let file = json!({
        "url": Api::url("/table.bin"), "level": 0, "include": ["raw"], "cache_ttl_s": 600,
    });
    let bytes = api.post(&token, "/v1/fetch", &file).await.json();
    assert_eq!(bytes["outcome"], "ok", "{bytes}");
    assert_eq!(bytes["missing"], lacks(&["raw_body"]), "{bytes}");

    let work = api.work();
    for (job, item) in [
        (
            json!({
                "type": "batch", "urls": [Api::url("/shop")],
                "defaults": { "level": 3, "include": ["dom"] },
            }),
            0,
        ),
        (
            json!({
                "type": "flow", "level": 3, "include": ["headers"],
                "actions": [
                    { "action": "goto", "url": Api::url("/shop") },
                    { "action": "extract", "include": ["dom"] },
                ],
            }),
            1,
        ),
    ] {
        let reply = api.post(&token, "/v1/jobs", &job).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
        let id = reply.json()["id"].as_str().unwrap().to_owned();
        let done = api.job_until(&token, &id, ended).await;
        assert_eq!(done["state"], "succeeded", "{done}");
        let items = api.job_items(&token, &id).await;
        let result = stored(&items[item]["request_id"]).await;
        assert_eq!(result["outcome"], "ok", "{result}");
        assert_eq!(result["missing"], lacks(&["dom_html"]), "{result}");
    }
    work.stop().await;

    // There is room again: the site is asked, and only then the cache.
    for folder in &folders {
        std::fs::remove_file(folder).unwrap();
    }
    for (asking, part) in [(&asking, "screenshot"), (&file, "raw_body")] {
        for cached in [false, true] {
            let answer = api.post(&token, "/v1/fetch", asking).await.json();
            assert_eq!(answer["cached"], cached, "{answer}");
            assert_eq!(answer["missing"], json!([]), "{answer}");
            assert!(answer["artifacts"][part].is_string(), "{answer}");
        }
    }
    api.shut_down().await;
}

/// A page whose document the browser could not read is `ok` without an
/// extraction. Whoever asked for no more than that is told that it is missing,
/// for a fetch and for a flow's capture, and the cache does not serve it.
#[tokio::test]
async fn an_extraction_of_a_document_that_could_not_be_read_is_named_missing() {
    let mut api = Api::start_with(1, 155, BROWSER_FAST, quick).await;
    let token = api.key_with(&[Scope::Fetch, Scope::Jobs], ROOMY).await.1;
    let answers = |reason: Option<&str>| {
        let missing: Vec<Value> = reason
            .iter()
            .map(|reason| json!({ "what": "dom_html", "reason": reason }))
            .collect();
        let dom = reason.is_none().then(|| article("Shop", &[]));
        api.lab.chromium.with(|sidecar| {
            sidecar.pages.insert(
                Api::url("/shop"),
                json!({
                    "title": "Shop", "dom_html": dom, "missing": missing,
                    "headers": [{ "name": "content-type", "value": "text/html" }],
                }),
            );
        });
    };
    let asking = json!({
        "url": Api::url("/shop"), "level": 3, "include": ["extract"], "cache_ttl_s": 600,
    });
    for reason in ["unreadable", "timeout"] {
        answers(Some(reason));
        let lacks = json!([{ "what": "extract", "reason": reason }]);
        let first = api.post(&token, "/v1/fetch", &asking).await.json();
        assert_eq!(first["outcome"], "ok", "{first}");
        assert_eq!(first["cached"], false, "{first}");
        assert_eq!(first["extract"], Value::Null, "{first}");
        assert_eq!(first["missing"], lacks, "{first}");
        let path = format!("/v1/results/{}", first["id"].as_str().unwrap());
        let later = api.get(&token, &path).await.json();
        assert_eq!(later["missing"], lacks, "{later}");
    }

    let work = api.work();
    let flow = json!({
        "type": "flow", "level": 3, "include": ["headers"],
        "actions": [
            { "action": "goto", "url": Api::url("/shop") },
            { "action": "extract", "include": ["extract"] },
        ],
    });
    let reply = api.post(&token, "/v1/jobs", &flow).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    let items = api.job_items(&token, &id).await;
    let path = format!("/v1/results/{}", items[1]["request_id"].as_str().unwrap());
    let captured = api.get(&token, &path).await.json();
    assert_eq!(captured["extract"], Value::Null, "{captured}");
    assert_eq!(
        captured["missing"],
        json!([{ "what": "extract", "reason": "timeout" }]),
        "{captured}"
    );
    work.stop().await;

    // A site's answer that has no document lacks nothing.
    answers(Some("no_document"));
    let none = api.post(&token, "/v1/fetch", &asking).await.json();
    assert_eq!(
        (&none["extract"], &none["missing"]),
        (&Value::Null, &json!([])),
        "{none}"
    );
    api.shut_down().await;
}

/// A text in ISO-8859-1: every character is one byte.
fn latin1(text: &str) -> Vec<u8> {
    text.chars()
        .map(|c| u8::try_from(u32::from(c)).unwrap())
        .collect()
}

/// The paths the site was asked for over the http path, in order.
async fn asked_over_http(api: &Api) -> Vec<String> {
    api.lab
        .site
        .received_requests()
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|request| request.url.path().to_owned())
        .collect()
}

/// QA round one's api-01, crawl-02, crawl-03, ssrf-05 (F99) and
/// extract-03, crawl-04 (F100), through the plain client of level 0 against
/// a site that sends real bytes: the sitemap is read, and a page is read in
/// the encoding it declares, by its header or by its `<meta>`, so that its
/// title, its text and its links are what it says.
#[tokio::test]
async fn at_level_zero_the_plain_clients_files_are_read_and_its_pages_decoded() {
    let mut api = Api::start_with(3, 155, BROWSER_FAST, quick).await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl, Scope::Fetch]).await;
    serve(
        &api,
        "/sitemap.xml",
        "application/xml",
        urlset(&[Api::url("/only")]),
    )
    .await;
    let words = (0..120)
        .map(|n| format!("wort{n}"))
        .collect::<Vec<_>>()
        .join(" ");
    // The home page in ISO-8859-1, declared by its header: a link to a page
    // whose name is not ASCII.
    serve(
        &api,
        "/",
        "text/html; charset=iso-8859-1",
        latin1(&format!(
            "<!doctype html><html><head><title>Café</title></head><body><article>\
             <h1>Café Müller</h1><p>Straße München {words}</p>\
             <p><a href=\"/für\">für</a></p>\
             </article></body></html>"
        )),
    )
    .await;
    // A page in Shift_JIS that says so in its <meta> only, and is long
    // enough to be read off the async threads.
    let mut sjis = b"<!doctype html><html><head><meta charset=\"shift_jis\"><title>".to_vec();
    sjis.extend_from_slice(&[0x93, 0xfa, 0x96, 0x7b, 0x8c, 0xea]);
    sjis.extend_from_slice(
        format!(
            "</title></head><body><article>{}</article></body></html>",
            format!("<p>{words}</p>").repeat(40)
        )
        .as_bytes(),
    );
    assert!(sjis.len() > kage_http::aside::READ_IN_PLACE_BYTES);
    serve(&api, "/f%C3%BCr", "text/html", sjis).await;
    serve(
        &api,
        "/only",
        "text/html; charset=utf-8",
        article("Only", &[]),
    )
    .await;
    let body = json!({
        "type": "crawl",
        "seeds": [Api::url("/")],
        "use_sitemaps": true,
        "max_depth": 1,
        "defaults": { "level": 0, "include": ["extract", "raw"] },
    });
    let reply = api.post(&token, "/v1/jobs", &body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");

    // The sitemap first, then the pages; nobody's browser was asked for
    // anything.
    let asked = asked_over_http(&api).await;
    assert_eq!(asked[0], "/sitemap.xml", "{asked:?}");
    let mut pages: Vec<&str> = asked[1..].iter().map(String::as_str).collect();
    pages.sort_unstable();
    assert_eq!(pages, ["/", "/f%C3%BCr", "/only"]);
    assert_eq!(paths(&api), Vec::<String>::new());
    assert_eq!(
        done["crawl"]["sitemaps"],
        json!([
            { "site": "kage.test", "url": Api::url("/sitemap.xml"), "state": "read", "urls": 1 },
        ])
    );
    // Each page says what it says, in the encoding it declared (F100).
    let items = api.job_items(&token, &id).await;
    let mut read = BTreeSet::new();
    for item in &items {
        let result = api
            .get(
                &token,
                &format!("/v1/results/{}", item["request_id"].as_str().unwrap()),
            )
            .await
            .json();
        let at = item["url"]
            .as_str()
            .unwrap()
            .trim_start_matches(&Api::url(""));
        let title = result["extract"]["title"].as_str().unwrap().to_owned();
        read.insert((at.to_owned(), title));
        if at == "/" {
            let text = result["extract"]["text"].as_str().unwrap();
            assert!(text.starts_with("Café Müller"), "{text}");
            assert!(text.contains("Straße München"), "{text}");
            assert!(!text.contains('\u{fffd}'), "{text}");
            let links: Vec<&str> = result["extract"]["links"]
                .as_array()
                .unwrap()
                .iter()
                .map(|link| link["url"].as_str().unwrap())
                .collect();
            assert_eq!(links, [Api::url("/f%C3%BCr")]);
            // The body as text is the decoded text too, and the stored
            // result says the same.
            let raw = result["raw_body"].as_str().unwrap();
            assert!(raw.contains("<title>Café</title>"), "{raw}");
        }
        if at == "/f%C3%BCr" {
            let raw = result["raw_body"].as_str().unwrap();
            assert!(raw.contains("<title>日本語</title>"), "{raw}");
            assert!(raw.ends_with("</article></body></html>"), "{raw}");
        }
    }
    assert_eq!(
        read,
        BTreeSet::from([
            ("/".to_owned(), "Café".to_owned()),
            ("/f%C3%BCr".to_owned(), "日本語".to_owned()),
            ("/only".to_owned(), "Only".to_owned()),
        ])
    );

    // The host with the DNS root's dot is the same site (F104): the page is
    // asked for without it.
    let dotted = Api::url("/only").replacen("shop.kage.test", "shop.kage.test.", 1);
    let read = api
        .post(&token, "/v1/fetch", &json!({ "url": dotted, "level": 0 }))
        .await
        .json();
    assert_eq!(read["outcome"], "ok", "{read}");
    assert_eq!(read["final_url"], Api::url("/only"));
    let asked_now = asked_over_http(&api).await;
    assert_eq!(asked_now.len(), asked.len() + 1);
    assert_eq!(asked_now.last().map(String::as_str), Some("/only"));
    work.stop().await;
    api.shut_down().await;
}

/// A browser's body says the same in the answer, in the stored result and
/// at level 0 (F100): bytes that are UTF-8 under a header that says Latin-1
/// (a server's default charset) are read as the header says, as the
/// browser read them, though the sidecar sends them as text; bytes in
/// Latin-1, which it sends as base64, are read as Latin-1.
#[tokio::test]
async fn a_browsers_body_reads_the_same_in_the_answer_and_in_the_stored_result() {
    use base64::Engine as _;

    let mut api = Api::start(3, 155, BROWSER_FAST).await;
    let token = api.key(&[Scope::Fetch]).await;
    let declared = json!([{ "name": "Content-Type", "value": "text/html; charset=iso-8859-1" }]);
    let utf8 = "<!doctype html><title>Café</title>";
    let latin1 =
        base64::engine::general_purpose::STANDARD.encode(b"<!doctype html><title>Caf\xe9</title>");
    api.lab.chromium.with(|sidecar| {
        sidecar.pages.insert(
            Api::url("/mislabelled"),
            json!({
                "title": "CafÃ©", "headers": declared, "dom_html": article("Cafe", &[]),
                "raw_body": { "data": utf8, "encoding": "utf8", "bytes": utf8.len(), "truncated": false },
            }),
        );
        sidecar.pages.insert(
            Api::url("/latin"),
            json!({
                "title": "Café", "headers": declared, "dom_html": article("Cafe", &[]),
                "raw_body": { "data": latin1, "encoding": "base64", "bytes": 34, "truncated": false },
            }),
        );
    });
    for level in [2, 3] {
        for (at, expected) in [
            ("/mislabelled", "<!doctype html><title>CafÃ©</title>"),
            ("/latin", "<!doctype html><title>Café</title>"),
        ] {
            let mut asked = json!({ "url": Api::url(at), "level": level, "include": ["raw"], "max_retries": 0 });
            if level == 3 {
                asked["behavior"] = json!({ "scroll_depth": 0, "dwell_ms": 1000 });
            }
            let fresh = api.post(&token, "/v1/fetch", &asked).await.json();
            assert_eq!(fresh["outcome"], "ok", "{fresh}");
            assert_eq!(fresh["raw_body"], expected, "level {level} {at}: {fresh}");
            let stored = api
                .get(
                    &token,
                    &format!("/v1/results/{}", fresh["id"].as_str().unwrap()),
                )
                .await
                .json();
            assert_eq!(
                stored["raw_body"], expected,
                "level {level} {at}, stored: {stored}"
            );
        }
    }
    api.shut_down().await;
}

/// QA round one's extract-04 (F122), extract-08 (F124) and round two's
/// http-08 (F180), through the plain client of level 0: a body cut at
/// `max_body_bytes` says so in the answer, its attempt, its extraction and
/// its stored result, and is not put into the cache; a cache hit whose body
/// is gone from the disk is a miss and a visit, which fills the entry again;
/// bytes of no type that are no text get no extraction, as they get no
/// `raw_body`.
#[tokio::test]
async fn the_answer_says_what_it_read_of_a_page_and_the_cache_keeps_only_whole_ones() {
    // Level 0 leaves through the site's plain exit: a scout of its own.
    let mut api = Api::start(3, 155, BROWSER_FAST).await;
    let token = api.key(&[Scope::Fetch]).await;
    let words = (0..300)
        .map(|n| format!("word{n}"))
        .collect::<Vec<_>>()
        .join(" ");
    let page = format!(
        "<!doctype html><html><head><title>Big</title></head><body><article><p>{words}</p>\
         <p>THEVERYEND</p></article></body></html>"
    );
    serve(&api, "/big", "text/html; charset=utf-8", page.clone()).await;
    let cut = json!({
        "url": Api::url("/big"),
        "level": 0,
        "include": ["raw", "extract"],
        "max_body_bytes": 1000,
        "cache_ttl_s": 600,
    });
    let first = api.post(&token, "/v1/fetch", &cut).await;
    assert_eq!(first.status, StatusCode::OK, "{:?}", first.json());
    let first = first.json();
    assert_eq!(first["outcome"], "ok", "{first}");
    assert_eq!(first["truncated"], true);
    assert_eq!(first["attempts"][0]["truncated"], true);
    assert_eq!(first["raw_body"].as_str().unwrap().len(), 1000);
    assert_eq!(first["extract"]["truncated"], "max_body_bytes");
    assert!(
        !first["extract"]["text"]
            .as_str()
            .unwrap()
            .contains("THEVERYEND")
    );
    // Read later, the stored result says the same.
    let stored = api
        .get(
            &token,
            &format!("/v1/results/{}", first["id"].as_str().unwrap()),
        )
        .await
        .json();
    assert_eq!(
        (&stored["truncated"], &stored["attempts"][0]["truncated"]),
        (&json!(true), &json!(true))
    );
    assert_eq!(stored["extract"]["truncated"], "max_body_bytes");
    // Half a page is not served again: the same request is a visit.
    let again = api.post(&token, "/v1/fetch", &cut).await.json();
    assert_eq!(again["cached"], false);
    assert_eq!(asked_over_http(&api).await, ["/big", "/big"]);
    assert_eq!(count(&api, "response_cache").await, 0);

    // The whole page says nothing of the kind, and is kept.
    let whole = json!({
        "url": Api::url("/big"),
        "level": 0,
        "include": ["raw", "extract"],
        "cache_ttl_s": 600,
    });
    let kept = api.post(&token, "/v1/fetch", &whole).await.json();
    assert_eq!(kept["truncated"], false);
    assert_eq!(kept["attempts"][0]["truncated"], false);
    assert_eq!(kept["extract"]["truncated"], Value::Null);
    assert!(
        kept["extract"]["text"]
            .as_str()
            .unwrap()
            .contains("THEVERYEND")
    );
    assert_eq!(count(&api, "response_cache").await, 1);
    let hit = api.post(&token, "/v1/fetch", &whole).await.json();
    assert_eq!(hit["cached"], true);
    assert_eq!(hit["raw_body"], kept["raw_body"]);
    assert_eq!(asked_over_http(&api).await.len(), 3);

    // The body leaves the disk (a volume restored without it): the next
    // request is a miss and a visit, never `cached: true` without the body
    // it asked for, and the visit fills the entry again.
    let reference = kept["artifacts"]["raw_body"].as_str().unwrap();
    // The API's spelling: a prefix and the UUID without dashes.
    let simple = reference.rsplit('_').next().unwrap();
    let id = kage_core::ids::ArtifactId::from_uuid(uuid::Uuid::try_parse(simple).unwrap());
    let artifact = api.artifacts.get(id).await.unwrap().unwrap();
    std::fs::remove_file(
        api.artifacts
            .blob_path(&artifact.content_hash, artifact.encoding),
    )
    .unwrap();
    let missed = api.post(&token, "/v1/fetch", &whole).await.json();
    assert_eq!(missed["cached"], false);
    assert_eq!(missed["raw_body"], kept["raw_body"]);
    assert_eq!(asked_over_http(&api).await.len(), 4);
    let refilled = api.post(&token, "/v1/fetch", &whole).await.json();
    assert_eq!(refilled["cached"], true);
    assert_eq!(refilled["raw_body"], kept["raw_body"]);
    assert_eq!(asked_over_http(&api).await.len(), 4);

    // Bytes of no type that are no text: no `raw_body`, and no extraction.
    Mock::given(method("GET"))
        .and(path("/bin"))
        .respond_with(
            ResponseTemplate::new(200).set_body_bytes(vec![0x00, 0x01, 0xfe, 0xe9, 0x10, 0x80]),
        )
        .mount(&api.lab.site)
        .await;
    let binary = api
        .post(
            &token,
            "/v1/fetch",
            &json!({ "url": Api::url("/bin"), "level": 0, "include": ["raw", "headers", "extract"] }),
        )
        .await
        .json();
    assert_eq!(binary["outcome"], "ok");
    assert!(
        binary["headers"]
            .as_array()
            .unwrap()
            .iter()
            .all(|header| header["name"] != "content-type"),
        "{binary}"
    );
    assert_eq!(
        (&binary["raw_body"], &binary["extract"]),
        (&Value::Null, &Value::Null)
    );
    // Text of no type is a page, as it is a `raw_body`.
    Mock::given(method("GET"))
        .and(path("/untyped"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(page.clone().into_bytes()))
        .mount(&api.lab.site)
        .await;
    let untyped = api
        .post(
            &token,
            "/v1/fetch",
            &json!({ "url": Api::url("/untyped"), "level": 0, "include": ["raw", "extract"] }),
        )
        .await
        .json();
    assert_eq!(untyped["extract"]["title"], "Big", "{untyped}");
    api.shut_down().await;
}

/// F88, second step: a browser hands over more of a document than the
/// caller keeps, for the verdict alone. The answer, the extraction, the
/// stored body and the stored result are the caller's cut. A cut page is not
/// put into the cache; a page within the limit is, for requests that name
/// the same limit.
#[tokio::test]
async fn only_the_callers_cut_of_a_browsers_page_goes_on() {
    let mut api = Api::start(3, 155, BROWSER_FAST).await;
    let token = api.key(&[Scope::Fetch]).await;
    let words = (0..300)
        .map(|n| format!("wörd{n}"))
        .collect::<Vec<_>>()
        .join(" ");
    let page = format!(
        "<html><head><title>Big</title></head><body><article><p>{words}</p>\
         <p>THEVERYEND</p></article></body></html>"
    );
    api.lab.chromium.with(|sidecar| {
        sidecar.pages.insert(
            Api::url("/big"),
            json!({ "title": "Big", "dom_html": page }),
        );
    });
    // A limit inside a character.
    let limit = (900..page.len())
        .find(|at| !page.is_char_boundary(*at))
        .unwrap();
    let cut = json!({
        "url": Api::url("/big"),
        "level": 3,
        "include": ["dom", "extract"],
        "max_body_bytes": limit,
        "cache_ttl_s": 600,
    });
    let first = api.post(&token, "/v1/fetch", &cut).await.json();
    assert_eq!(first["outcome"], "ok", "{first}");
    assert_eq!(first["dom_html"], page[..limit - 1]);
    assert_eq!(first["truncated"], true);
    assert_eq!(first["attempts"][0]["truncated"], true);
    assert_eq!(first["extract"]["truncated"], "max_body_bytes");
    let text = first["extract"]["text"].as_str().unwrap();
    assert!(text.contains("wörd10 ") && !text.contains("wörd299"));
    let stored = api
        .get(
            &token,
            &format!("/v1/results/{}", first["id"].as_str().unwrap()),
        )
        .await
        .json();
    assert_eq!(stored["dom_html"], first["dom_html"]);
    assert_eq!(stored["extract"], first["extract"]);
    assert_eq!(count(&api, "response_cache").await, 0);

    // No limit: a visit of its own, whole and kept.
    let mut whole = cut.clone();
    whole.as_object_mut().unwrap().remove("max_body_bytes");
    let kept = api.post(&token, "/v1/fetch", &whole).await.json();
    assert_eq!(
        (&kept["cached"], &kept["truncated"]),
        (&json!(false), &json!(false))
    );
    assert_eq!(kept["dom_html"], page);
    assert_eq!(count(&api, "response_cache").await, 1);
    // The cut request is not answered with it.
    let again = api.post(&token, "/v1/fetch", &cut).await.json();
    assert_eq!(again["cached"], false, "{again}");
    assert_eq!(again["dom_html"], first["dom_html"]);
    assert_eq!(count(&api, "response_cache").await, 1);
    // A limit the page is within: whole, and an entry of its own.
    let mut roomy = cut.clone();
    roomy["max_body_bytes"] = json!(page.len());
    for cached in [false, true] {
        let within = api.post(&token, "/v1/fetch", &roomy).await.json();
        assert_eq!(within["cached"], cached, "{within}");
        assert_eq!(within["truncated"], false);
        assert_eq!(within["dom_html"], page);
        assert_eq!(count(&api, "response_cache").await, 2);
    }
    api.shut_down().await;
}

/// QA round one's extract-06 (F123): at levels 2 and 3 the links an
/// extraction lists are those the browser shows; one a style sheet hides
/// is left out, as a crawl leaves it out. The browser is asked for them.
#[tokio::test]
async fn an_extraction_in_a_browser_lists_the_links_a_reader_sees() {
    let mut api = Api::start(1, 155, BROWSER_FAST).await;
    let token = api.key(&[Scope::Fetch]).await;
    let html = article("Hidden", &["/shown", "/classhid"]);
    api.lab.chromium.with(|sidecar| {
        sidecar.pages.insert(
            Api::url("/hidden"),
            json!({
                "title": "Hidden",
                "dom_html": html,
                "links": [
                    { "url": Api::url("/"), "text": "Home", "rel": [], "visible": true, "furniture": true },
                    { "url": Api::url("/shown"), "text": "the page at /shown", "rel": [], "visible": true, "furniture": false },
                    { "url": Api::url("/classhid"), "text": "the page at /classhid", "rel": [], "visible": false, "furniture": false },
                ],
            }),
        );
    });
    let asked = json!({
        "url": Api::url("/hidden"),
        "level": 3,
        "include": ["extract"],
        "behavior": { "scroll_depth": 0, "dwell_ms": 1000 },
    });
    let result = api.post(&token, "/v1/fetch", &asked).await.json();
    assert_eq!(result["outcome"], "ok", "{result}");
    let links: Vec<&str> = result["extract"]["links"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|link| link["url"].as_str())
        .collect();
    assert_eq!(links, [Api::url("/"), Api::url("/shown")]);
    let navigation = api
        .lab
        .chromium
        .with(|sidecar| sidecar.navigated.last().cloned().unwrap());
    assert_eq!(navigation["capture"]["links"], true);
    // A request that does not want the links does not ask for them.
    let mut lean = asked.clone();
    lean["extract"] = json!({ "links": false });
    let result = api.post(&token, "/v1/fetch", &lean).await.json();
    assert_eq!(result["extract"]["links"], Value::Null);
    let navigation = api
        .lab
        .chromium
        .with(|sidecar| sidecar.navigated.last().cloned().unwrap());
    assert_eq!(navigation["capture"]["links"], Value::Null);
    api.shut_down().await;
}

/// The files an index names count towards `crawl.max_sitemaps` with the
/// index: what is beyond it is listed and not read. A file on another host
/// of the site is the site's, one of another site is not.
#[tokio::test]
async fn a_crawl_reads_as_many_sitemaps_of_an_index_as_it_may() {
    let mut api = Api::start_with(3, 155, BROWSER_FAST, |config| {
        quick(config);
        config.crawl.max_sitemaps = 3;
    })
    .await;
    // The other host of the site is served by the same server.
    for proxy in &api.lab.proxies {
        proxy.route("maps.kage.test:80", *api.lab.site.address());
    }
    let named = [
        Api::url("/maps/a.xml"),
        "http://elsewhere.test/map.xml".to_owned(),
        "http://maps.kage.test/b.xml".to_owned(),
        Api::url("/maps/c.xml"),
    ];
    let index = format!(
        "<sitemapindex xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">{}</sitemapindex>",
        named
            .iter()
            .map(|url| format!("<sitemap><loc>{url}</loc></sitemap>"))
            .collect::<Vec<_>>()
            .concat()
    );
    serve(&api, "/sitemap.xml", "application/xml", index).await;
    for (at, page) in [
        ("/maps/a.xml", Api::url("/from-a")),
        ("/b.xml", "http://maps.kage.test/from-b".to_owned()),
        ("/maps/c.xml", Api::url("/from-c")),
    ] {
        serve(&api, at, "application/xml", urlset(&[page])).await;
    }
    for page in ["/", "/from-a", "/from-b", "/from-c"] {
        serve(&api, page, "text/html; charset=utf-8", article("Page", &[])).await;
    }
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let body = json!({
        "type": "crawl", "seeds": [Api::url("/")], "use_sitemaps": true,
        "defaults": { "level": 0 },
    });
    let reply = api.post(&token, "/v1/jobs", &body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    let listed: Vec<_> = done["crawl"]["sitemaps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| {
            let text = |name: &str| file[name].as_str().unwrap().to_owned();
            (text("url"), text("state"), file["urls"].as_u64().unwrap())
        })
        .collect();
    let expected = [
        (Api::url("/sitemap.xml"), "index", 3),
        (named[0].clone(), "read", 1),
        (named[2].clone(), "read", 1),
        (named[3].clone(), "not_read", 0),
    ]
    .map(|(url, state, urls)| (url, state.to_owned(), urls));
    assert_eq!(listed, expected, "{done}");
    let mut asked = asked_over_http(&api).await;
    asked.sort_unstable();
    assert_eq!(
        asked,
        [
            "/",
            "/b.xml",
            "/from-a",
            "/from-b",
            "/maps/a.xml",
            "/sitemap.xml"
        ]
    );
    work.stop().await;
    api.shut_down().await;
}

/// QA round one's crawl-01 (F118), through the plain client of level 0: a
/// crawl takes links from HTML only, never from the escaped quotes of a JSON
/// body, a plain file or an XML file, which a browser shows as text. A site
/// without a sitemap is read without one, and `crawl.sitemaps` says so.
#[tokio::test]
async fn a_crawl_takes_links_from_html_only() {
    let mut api = Api::start_with(3, 155, BROWSER_FAST, quick).await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl, Scope::Fetch]).await;
    serve(
        &api,
        "/",
        "text/html; charset=utf-8",
        article("Home", &["/json", "/txt", "/xml", "/untyped"]),
    )
    .await;
    // The same JSON with no type at all (QA round three's crawl-01): text
    // to a browser's sniffing, so no links either.
    Mock::given(method("GET"))
        .and(path("/untyped"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(
            format!(r#"{{"html":"<a href="{}">x</a>"}}"#, "/fromuntyped").into_bytes(),
        ))
        .mount(&api.lab.site)
        .await;
    serve(
        &api,
        "/json",
        "application/json",
        format!(r#"{{"html":"<a href=\"{}\">x</a>"}}"#, "/fromjson"),
    )
    .await;
    serve(
        &api,
        "/txt",
        "text/plain",
        "<a href=\"/fromtxt\">x</a> and words",
    )
    .await;
    serve(
        &api,
        "/xml",
        "application/xml",
        "<?xml version=\"1.0\"?><doc><a href=\"/fromxml\">x</a></doc>",
    )
    .await;
    for page in ["/fromjson", "/fromtxt", "/fromxml", "/fromuntyped"] {
        serve(&api, page, "text/html; charset=utf-8", article("Page", &[])).await;
    }

    let body = json!({
        "type": "crawl",
        "seeds": [Api::url("/")],
        "use_sitemaps": true,
        "max_depth": 2,
        "defaults": { "level": 0 },
    });
    let reply = api.post(&token, "/v1/jobs", &body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");

    let asked = asked_over_http(&api).await;
    assert_eq!(asked[0], "/sitemap.xml", "{asked:?}");
    let mut pages: Vec<&str> = asked[1..].iter().map(String::as_str).collect();
    pages.sort_unstable();
    assert_eq!(
        pages,
        ["/", "/json", "/txt", "/untyped", "/xml"],
        "{asked:?}"
    );
    assert_eq!(
        done["crawl"]["sitemaps"],
        json!([
            { "site": "kage.test", "url": Api::url("/sitemap.xml"), "state": "missing", "urls": 0 },
        ])
    );
    // The files were read and gave no links.
    for item in api.job_items(&token, &id).await {
        let at = item["url"]
            .as_str()
            .unwrap()
            .trim_start_matches(&Api::url(""));
        if matches!(at, "/json" | "/txt" | "/xml" | "/untyped") {
            assert_eq!(item["state"], "succeeded", "{item}");
            assert_eq!(item["crawl"]["links"]["found"], 0, "{item}");
        }
    }
    work.stop().await;
    api.shut_down().await;
}

/// QA round one's api-08, policy-08 and policy-09 (F116), through the
/// plain client of level 0: a successful HEAD, a 204 and an empty 200 of no
/// type are answers, never a block.
#[tokio::test]
async fn an_answer_that_has_no_document_is_no_block() {
    let mut api = Api::start(3, 155, BROWSER_FAST).await;
    let token = api.key(&[Scope::Fetch]).await;
    Mock::given(path("/page"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw("<html><body>A page with words.</body></html>", "text/html"),
        )
        .mount(&api.lab.site)
        .await;
    Mock::given(path("/nothing"))
        .respond_with(ResponseTemplate::new(204))
        .mount(&api.lab.site)
        .await;
    Mock::given(path("/empty"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&api.lab.site)
        .await;
    let fetch = |path: &str, method: &str| json!({ "url": Api::url(path), "level": 0, "method": method, "max_retries": 0 });
    for (path, method, status) in [
        ("/page", "HEAD", 200),
        ("/nothing", "GET", 204),
        ("/empty", "GET", 200),
    ] {
        let result = api
            .post(&token, "/v1/fetch", &fetch(path, method))
            .await
            .json();
        assert_eq!(
            (&result["outcome"], &result["status"], &result["block"]),
            (&json!("ok"), &json!(status), &Value::Null),
            "{method} {path}: {result}"
        );
    }
    // An empty HTML page is still the empty page it was.
    Mock::given(path("/blank"))
        .respond_with(ResponseTemplate::new(200).set_body_raw("", "text/html"))
        .mount(&api.lab.site)
        .await;
    let blank = api
        .post(&token, "/v1/fetch", &fetch("/blank", "GET"))
        .await
        .json();
    assert_eq!(blank["outcome"], "soft_block", "{blank}");
    api.shut_down().await;
}

/// QA round one's policy-08 and extract-07 (F116), in a browser: a 204,
/// which Chrome breaks off as `aborted` and leaves the tab on what it
/// showed, and a page whose content is in a frame are answers, never a
/// failure and never a block; nothing of the document the tab still shows
/// is returned for the 204.
#[tokio::test]
async fn in_a_browser_no_content_and_a_page_of_frames_are_answers() {
    let mut api = Api::start(1, 155, BROWSER_FAST).await;
    let token = api.key(&[Scope::Fetch]).await;
    api.lab.chromium.with(|sidecar| {
        sidecar.pages.insert(
            Api::url("/nothing"),
            json!({
                "status": 204,
                "headers": [],
                "error": { "code": "aborted", "message": "net::ERR_ABORTED", "net_error": null },
                "dom_html": "<html><head></head><body>the page before</body></html>",
            }),
        );
        sidecar.pages.insert(
            Api::url("/frames"),
            json!({
                "headers": [{ "name": "content-type", "value": "text/html" }],
                "dom_html": "<html><head><title>F</title></head><body><iframe src=\"/a\" width=\"800\" height=\"600\"></iframe></body></html>",
            }),
        );
    });
    let ask = |path: &str| {
        json!({
            "url": Api::url(path), "level": 3, "max_retries": 0, "include": ["dom"],
            "behavior": { "scroll_depth": 0, "dwell_ms": 1000 },
        })
    };
    let nothing = api.post(&token, "/v1/fetch", &ask("/nothing")).await.json();
    assert_eq!(
        (&nothing["outcome"], &nothing["status"], &nothing["reason"]),
        (&json!("ok"), &json!(204), &Value::Null),
        "{nothing}"
    );
    assert_eq!(nothing["dom_html"], Value::Null, "{nothing}");
    assert_eq!(nothing["attempts"].as_array().unwrap().len(), 1);
    let frames = api.post(&token, "/v1/fetch", &ask("/frames")).await.json();
    assert_eq!(
        (&frames["outcome"], &frames["block"]),
        (&json!("ok"), &Value::Null),
        "{frames}"
    );
    api.shut_down().await;
}

/// QA round three's class-02: a site's `304` to a typed address the
/// browser kept no page for. Chrome breaks the load off as it does a
/// `204`, and its engine reports the wire's `304` and its fields; Camoufox
/// reports the `304` as a page. Both are `ok` with the site's `304`, as at
/// level 0, never `aborted`, and nothing of the tab is returned.
#[tokio::test]
async fn in_a_browser_a_304_with_no_kept_page_is_the_sites_answer() {
    let mut api = Api::start(1, 155, BROWSER_FAST).await;
    let token = api.key(&[Scope::Fetch]).await;
    api.lab.chromium.with(|sidecar| {
        sidecar.pages.insert(
            Api::url("/not-modified"),
            json!({
                "status": 304,
                "headers": [{ "name": "ETag", "value": "\"x\"" }],
                "error": { "code": "aborted", "message": "net::ERR_ABORTED", "net_error": "ERR_ABORTED" },
                "dom_html": "<html><head></head><body>the page before</body></html>",
            }),
        );
        sidecar.pages.insert(
            Api::url("/not-modified-shown"),
            json!({
                "status": 304,
                "title": "",
                "headers": [{ "name": "ETag", "value": "\"x\"" }],
                "dom_html": "<html><head></head><body></body></html>",
            }),
        );
    });
    for path in ["/not-modified", "/not-modified-shown"] {
        let asked = json!({
            "url": Api::url(path), "level": 2, "max_retries": 0, "include": ["dom", "headers"],
        });
        let got = api.post(&token, "/v1/fetch", &asked).await.json();
        assert_eq!(
            (&got["outcome"], &got["status"], &got["reason"]),
            (&json!("ok"), &json!(304), &Value::Null),
            "{path}: {got}"
        );
        assert_eq!(got["attempts"].as_array().unwrap().len(), 1, "{got}");
        assert_eq!(got["block"], Value::Null, "{got}");
        if path == "/not-modified" {
            // Nothing of the page the tab still shows.
            assert_eq!(got["dom_html"], Value::Null, "{got}");
        }
    }
    api.shut_down().await;
}

/// F225: a typed address answered with a file returns the file, asked for as
/// the document or as the raw body, cut and marked at its limit, with its
/// name as text; read later and from the cache it is the same. What was asked
/// for and cannot be had of a file is named with why (F266).
#[tokio::test]
async fn a_file_the_browser_saved_is_the_result() {
    let mut api = Api::start(1, 155, BROWSER_FAST).await;
    let token = api.key(&[Scope::Fetch]).await;
    let saved = |file: Value, raw: Value, missing: Value| {
        json!({
            "status": 200,
            "title": null,
            "headers": [{ "name": "content-type", "value": "application/octet-stream" }],
            "error": { "code": "aborted", "message": "the answer is a file", "net_error": null },
            "dom_html": null,
            "raw_body": raw,
            "download": file,
            "missing": missing,
        })
    };
    let no_page = json!([
        { "what": "dom_html", "reason": "no_document" },
        { "what": "pdf", "reason": "no_document" },
    ]);
    // Bytes that are no text: 0x00 0xff 0x80.
    let binary = json!({ "data": "AP+A", "encoding": "base64", "bytes": 3, "truncated": false });
    api.lab.chromium.with(|sidecar| {
        sidecar.pages.insert(
            Api::url("/whole.bin"),
            saved(
                json!({ "file_name": "../../etc/\u{202e}cron\n.bin" }),
                binary,
                no_page.clone(),
            ),
        );
        // Cut in the middle of the two bytes of an "é".
        sidecar.pages.insert(
            Api::url("/long.csv"),
            saved(
                json!({ "file_name": null }),
                json!({ "data": "YWJjww==", "encoding": "base64", "bytes": 9_000, "truncated": true }),
                no_page.clone(),
            ),
        );
        sidecar.pages.insert(
            Api::url("/held.bin"),
            saved(
                json!({ "file_name": null }),
                Value::Null,
                json!([{ "what": "raw_body", "reason": "download_held" }]),
            ),
        );
        // Longer than a caller takes, whole where the sidecar is let.
        sidecar.pages.insert(
            Api::url("/roomy.csv"),
            saved(
                json!({ "file_name": "roomy.csv" }),
                json!({
                    "data": "a".repeat(5_000), "encoding": "utf8", "bytes": 5_000, "truncated": false,
                }),
                no_page.clone(),
            ),
        );
        // One that had not come whole in time: a load that failed.
        let mut late = saved(Value::Null, Value::Null, json!([]));
        late["error"] = json!({ "code": "timeout", "message": "late", "net_error": null });
        sidecar.pages.insert(Api::url("/late.bin"), late);
    });
    let read = async |path: &str, include: Value, ttl: u64| {
        let mut asked = json!({
            "url": Api::url(path), "level": 2, "max_retries": 0, "include": include,
        });
        if ttl > 0 {
            asked["cache_ttl_s"] = json!(ttl);
        }
        let got = api.post(&token, "/v1/fetch", &asked).await.json();
        assert_eq!(
            (&got["outcome"], &got["status"], &got["reason"]),
            (&json!("ok"), &json!(200), &json!("download")),
            "{path}: {got}"
        );
        let id = got["id"].as_str().unwrap().to_owned();
        let stored = api.get(&token, &format!("/v1/results/{id}")).await.json();
        for part in ["raw_body", "artifacts", "download", "missing", "truncated"] {
            assert_eq!(stored[part], got[part], "{path} {part}: {stored}");
        }
        got
    };
    for include in [json!(["dom"]), json!(["raw"]), json!(["dom", "raw", "pdf"])] {
        let got = read("/whole.bin", include.clone(), 0).await;
        // The site's words, without what would turn a line around or end it.
        assert_eq!(
            got["download"],
            json!({ "file_name": "../../etc/cron.bin" }),
            "{got}"
        );
        assert_eq!(got["truncated"], false, "{got}");
        // No text, so the body is the artifact's.
        assert_eq!(got["raw_body"], Value::Null, "{got}");
        let artifact = got["artifacts"]["raw_body"].as_str().unwrap().to_owned();
        let bytes = api.get(&token, &format!("/v1/artifacts/{artifact}")).await;
        assert_eq!(bytes.body.as_ref(), [0x00, 0xff, 0x80], "{include}");
        // Only what was asked for is missing.
        let missing: Vec<Value> = no_page
            .as_array()
            .unwrap()
            .iter()
            .filter(|part| {
                let part = part["what"].as_str().unwrap().trim_end_matches("_html");
                include.as_array().unwrap().contains(&json!(part))
            })
            .cloned()
            .collect();
        assert_eq!(got["missing"], json!(missing), "{include}: {got}");
    }
    // The browser is asked to hand a file over only where a body is wanted.
    read("/whole.bin", json!(["screenshot"]), 0).await;
    read("/whole.bin", json!(["extract"]), 0).await;
    let asked = api.lab.chromium.with(|sidecar| {
        let files = sidecar
            .navigated
            .iter()
            .filter(|asked| asked["url"] == Api::url("/whole.bin"));
        files
            .map(|asked| asked["capture"]["file"].clone())
            .collect::<Vec<_>>()
    });
    assert_eq!(
        asked,
        [
            Value::Null,
            Value::Null,
            Value::Null,
            json!(false),
            json!(false)
        ]
    );
    let cut = read("/long.csv", json!(["dom"]), 600).await;
    assert_eq!(cut["truncated"], true, "{cut}");
    assert_eq!(cut["raw_body"], "abc", "{cut}");
    assert_eq!(cut["download"], json!({ "file_name": null }), "{cut}");
    // The whole file is kept for the next caller, who gets it as the first
    // did; the cut one is not, nor the one that did not come in time.
    let first = read("/whole.bin", json!(["dom"]), 600).await;
    let again = read("/whole.bin", json!(["dom"]), 600).await;
    assert_eq!(
        (&first["cached"], &again["cached"]),
        (&json!(false), &json!(true))
    );
    for part in ["download", "missing"] {
        assert_eq!(first[part], again[part], "{part}: {again}");
    }
    assert!(again["artifacts"]["raw_body"].is_string(), "{again}");
    let recut = read("/long.csv", json!(["dom"]), 600).await;
    assert_eq!(recut["cached"], false, "{recut}");
    read("/held.bin", json!(["raw"]), 600).await;
    let held = read("/held.bin", json!(["raw"]), 600).await;
    assert_eq!(held["cached"], false, "{held}");
    assert_eq!(held["raw_body"], Value::Null, "{held}");
    assert_eq!(
        held["missing"],
        json!([{ "what": "raw_body", "reason": "download_held" }]),
        "{held}"
    );
    // The caller's limit holds for a file though a document is judged by more
    // than it (F88), whichever of the two was asked for.
    for include in [json!(["dom"]), json!(["raw"])] {
        let small = json!({
            "url": Api::url("/roomy.csv"), "level": 2, "max_retries": 0,
            "include": include, "max_body_bytes": 1_000,
        });
        let small = api.post(&token, "/v1/fetch", &small).await.json();
        assert_eq!(small["reason"], "download", "{small}");
        assert_eq!(small["raw_body"], "a".repeat(1_000), "{include}");
        assert_eq!(small["truncated"], true, "{include}: {small}");
    }
    // As level 1 ends with a body it did not get in time.
    let late = json!({
        "url": Api::url("/late.bin"), "level": 2, "max_retries": 0, "include": ["raw"],
    });
    let late = api.post(&token, "/v1/fetch", &late).await.json();
    assert_eq!(
        (&late["outcome"], &late["reason"], &late["download"]),
        (&json!("timeout"), &json!("timeout"), &Value::Null),
        "{late}"
    );
    api.shut_down().await;
}

/// An extraction that reached the most it holds says so in the answer, in
/// its stored result and from the cache, and says of its links what it says
/// of any.
#[tokio::test]
async fn an_extraction_that_reached_the_most_it_holds_says_so() {
    let mut api = Api::start(3, 155, BROWSER_FAST).await;
    let token = api.key(&[Scope::Fetch]).await;
    let title = "word ".repeat(2000);
    let page = format!(
        "<!doctype html><html><head><title>Long</title></head><body><main><h1>{title}</h1>\
         <p>The end. <a href=\"/{}\">long</a> <a href=\"/next\">next</a></p></main></body></html>",
        "a".repeat(9000)
    );
    serve(&api, "/long", "text/html; charset=utf-8", page).await;
    let asked = json!({
        "url": Api::url("/long"),
        "level": 0,
        "include": ["extract"],
        "cache_ttl_s": 600,
    });
    let first = api.post(&token, "/v1/fetch", &asked).await.json();
    assert_eq!(first["outcome"], "ok", "{first}");
    let stored = api
        .get(
            &token,
            &format!("/v1/results/{}", first["id"].as_str().unwrap()),
        )
        .await
        .json();
    let hit = api.post(&token, "/v1/fetch", &asked).await.json();
    assert_eq!(
        (&first["cached"], &hit["cached"]),
        (&json!(false), &json!(true))
    );
    for answer in [&first, &stored, &hit] {
        // The page itself was read whole.
        assert_eq!(answer["truncated"], false, "{answer}");
        let extract = &answer["extract"];
        assert_eq!(extract["truncated"], "extract_size");
        assert_eq!(extract["links_truncated"], true);
        assert_eq!(extract["links"].as_array().unwrap().len(), 1);
        assert!(extract["text"].as_str().unwrap().contains("The end."));
    }
    api.shut_down().await;
}
