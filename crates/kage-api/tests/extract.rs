//! Extraction, `robots.txt` and the response cache through the API (spec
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
use kage_core::domain::{KeyLimits, Scope};
use kage_core::duration::HumanDuration;
use serde_json::{Value, json};
use wiremock::matchers::{header_regex, method, path};
use wiremock::{Mock, ResponseTemplate};

/// A persona may leave a page after half a second, and nobody asks for a
/// `robots.txt`. Every request here is level 3: a person's browser.
const BROWSER_FAST: &str =
    "defaults: { pacing: fast, active_hours: ignore, min_dwell: 500ms }\ndomains: {}\n";

/// The same, with the site's `robots.txt` enforced.
const ENFORCED: &str = "defaults: { pacing: fast, active_hours: ignore, min_dwell: 500ms }\ndomains:\n  kage.test: { robots: enforce }\n";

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
    // Nobody asked for the site's robots.txt, and the result says so.
    assert_eq!(
        first["robots"],
        json!({ "fetched": false, "allowed": true, "matched_rule": null, "crawl_delay": null })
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
        "robots",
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
    // And a site whose policy leaves its robots.txt alone has nothing a
    // request could have enforced.
    let mut enforcing = asking.clone();
    enforcing["robots"] = json!("enforce");
    let problem = api
        .post(&other, "/v1/fetch", &enforcing)
        .await
        .problem(StatusCode::UNPROCESSABLE_ENTITY, "robots_ignored");
    assert_eq!(problem["field"], "robots");
    assert_eq!(paths(&api).len(), 4);
    assert_eq!(count(&api, "robots_cache").await, 0);
    api.shut_down().await;
}

#[tokio::test]
async fn where_a_robots_txt_is_enforced_a_scout_asks_and_what_it_disallows_is_not_fetched() {
    let mut api = Api::start(3, 155, ENFORCED).await;
    let token = api.key(&[Scope::Fetch]).await;
    show_file(
        &api,
        "/robots.txt",
        "User-agent: *\nDisallow: /private\nCrawl-delay: 1\n",
    );
    show(&api, "/open", &article("Open", &[]), &[]);
    show(&api, "/private/ledger", &article("Ledger", &[]), &[]);
    let quickly = |path: &str| {
        json!({
            "url": Api::url(path),
            "level": 3,
            "behavior": { "scroll_depth": 0, "dwell_ms": 1000 },
            "max_retries": 0,
        })
    };

    // The first fetch of the origin waits for the file: the scout asks for
    // it, typed, in its own window, and the reader then reads the page.
    let reply = api.post(&token, "/v1/fetch", &quickly("/open")).await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.json());
    let open = reply.json();
    assert_eq!(open["outcome"], "ok");
    assert_eq!(
        open["robots"],
        json!({ "fetched": true, "allowed": true, "matched_rule": null, "crawl_delay": 1.0 })
    );
    let asked = navigated(&api);
    assert_eq!(
        asked
            .iter()
            .map(|(path, _)| path.as_str())
            .collect::<Vec<_>>(),
        ["/robots.txt", "/open"]
    );
    let (scout, reader) = (asked[0].1.clone(), asked[1].1.clone());
    assert_ne!(scout, reader);
    let file = api
        .lab
        .chromium
        .with(|sidecar| sidecar.navigated[0].clone());
    assert_eq!(file["behavior"]["entry"]["strategy"], "direct");
    assert_eq!(file["capture"]["raw"], true);
    assert_eq!(count(&api, "robots_cache").await, 1);
    assert_eq!(count(&api, "site_scouts").await, 1);

    // What the file disallows is not asked for: the answer is a result
    // that names the rule, and nothing reached the site.
    let reply = api
        .post(&token, "/v1/fetch", &quickly("/private/ledger"))
        .await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.json());
    let denied = reply.json();
    assert_eq!(denied["outcome"], "robots_denied");
    assert_eq!(denied["attempts"], json!([]));
    assert_eq!(
        (&denied["status"], &denied["persona"]),
        (&Value::Null, &Value::Null)
    );
    assert_eq!(
        denied["robots"],
        json!({
            "fetched": true, "allowed": false, "matched_rule": "Disallow: /private",
            "crawl_delay": 1.0,
        })
    );
    assert_eq!(navigated(&api).len(), 2);
    let stored = api
        .get(
            &token,
            &format!("/v1/results/{}", denied["id"].as_str().unwrap()),
        )
        .await
        .json();
    assert_eq!(stored["outcome"], "robots_denied");
    assert_eq!(stored["robots"], denied["robots"]);

    // More pages: one request for the file, and the scout reads none.
    for _ in 0..3 {
        let again = api
            .post(&token, "/v1/fetch", &quickly("/open"))
            .await
            .json();
        assert_eq!(again["outcome"], "ok");
    }
    let asked = navigated(&api);
    assert_eq!(
        asked
            .iter()
            .filter(|(path, _)| path == "/robots.txt")
            .count(),
        1
    );
    let readers: BTreeSet<&str> = asked
        .iter()
        .filter(|(path, _)| path != "/robots.txt")
        .map(|(_, window)| window.as_str())
        .collect();
    assert!(!readers.contains(scout.as_str()), "{asked:?}");

    // A request cannot ask for less than the policy enforces.
    for wish in ["ignore", "report"] {
        let mut asking = quickly("/private/ledger");
        asking["robots"] = json!(wish);
        let problem = api
            .post(&token, "/v1/fetch", &asking)
            .await
            .problem(StatusCode::UNPROCESSABLE_ENTITY, "robots_enforced");
        assert_eq!(problem["field"], "robots");
    }
    assert_eq!(navigated(&api).len(), asked.len());
    api.shut_down().await;
}

#[tokio::test]
async fn the_operator_gives_a_site_another_scout_and_the_trail_says_so() {
    let mut api = Api::start(3, 155, ENFORCED).await;
    let token = api.key(&[Scope::Fetch]).await;
    let admin = api.key(&[Scope::Admin]).await;
    show_file(&api, "/robots.txt", "User-agent: *\nAllow: /\n");
    show(&api, "/open", &article("Open", &[]), &[]);
    let fetched = api
        .post(
            &token,
            "/v1/fetch",
            &json!({
                "url": Api::url("/open"),
                "level": 3,
                "behavior": { "scroll_depth": 0, "dwell_ms": 1000 },
                "max_retries": 0,
            }),
        )
        .await;
    assert_eq!(fetched.json()["outcome"], "ok", "{:?}", fetched.json());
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
    // Who asked a host of the site: the scout for the file, the reader for
    // the page.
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

#[tokio::test]
async fn a_crawl_keeps_to_an_enforced_robots_txt_and_reads_the_sitemaps_it_names() {
    let mut api = Api::start_with(3, 155, ENFORCED, quick).await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl, Scope::Fetch]).await;
    show_file(
        &api,
        "/robots.txt",
        &format!(
            "User-agent: *\nDisallow: /private\nSitemap: {}\nSitemap: http://elsewhere.test/map.xml\n",
            Api::url("/maps/pages.xml")
        ),
    );
    show_file(
        &api,
        "/maps/pages.xml",
        &format!(
            "<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\
             <url><loc>{}</loc></url><url><loc>{}</loc></url></urlset>",
            Api::url("/only"),
            Api::url("/private/listed"),
        ),
    );
    show(
        &api,
        "/",
        &article("Home", &["/about", "/private/ledger"]),
        &["/about", "/private/ledger"],
    );
    show(&api, "/about", &article("About", &[]), &[]);
    show(&api, "/only", &article("Only", &[]), &[]);
    show(&api, "/private/ledger", &article("Ledger", &[]), &[]);
    show(&api, "/private/listed", &article("Listed", &[]), &[]);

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

    // The file was read first, then the sitemap it names (and not the
    // guess, and not another site's), then the pages it allows.
    let asked = navigated(&api);
    let order: Vec<&str> = asked.iter().map(|(path, _)| path.as_str()).collect();
    assert_eq!(order[..2], ["/robots.txt", "/maps/pages.xml"]);
    let mut pages: Vec<&str> = order[2..].to_vec();
    pages.sort_unstable();
    assert_eq!(pages, ["/", "/about", "/only"]);
    assert_eq!(
        done["crawl"]["sitemaps"],
        json!([
            { "site": "kage.test", "url": Api::url("/robots.txt"), "state": "read", "urls": 1 },
            { "site": "kage.test", "url": Api::url("/maps/pages.xml"), "state": "read", "urls": 2 },
        ])
    );
    // What the file disallows was never asked for and is no item: it is
    // counted, with its reason.
    assert_eq!(done["crawl"]["skipped"]["robots_denied"], 2);
    assert_eq!(done["items"]["total"], 3);
    // One scout for the file and the sitemap, and it read no page.
    let scouts: BTreeSet<&str> = asked[..2]
        .iter()
        .map(|(_, window)| window.as_str())
        .collect();
    let readers: BTreeSet<&str> = asked[2..]
        .iter()
        .map(|(_, window)| window.as_str())
        .collect();
    assert_eq!(scouts.len(), 1);
    assert!(scouts.is_disjoint(&readers), "{asked:?}");
    assert_eq!(count(&api, "site_scouts").await, 1);

    // Every page's result has what was extracted from it and the verdict.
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
        assert_eq!(result["robots"]["fetched"], true);
        assert_eq!(result["robots"]["allowed"], true);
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
    // The file is known, and the sitemap is asked for by the same scout.
    assert_eq!(later, ["/", "/about", "/maps/pages.xml", "/only"]);
    assert_eq!(
        asked
            .iter()
            .filter(|(path, _)| path == "/robots.txt")
            .count(),
        1
    );
    let sitemap_scouts: BTreeSet<&str> = asked
        .iter()
        .filter(|(path, _)| path == "/maps/pages.xml")
        .map(|(_, window)| window.as_str())
        .collect();
    assert_eq!(sitemap_scouts, scouts);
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

/// A file of the site that the server could not give: a `503`.
fn show_down(api: &Api, path: &str) {
    api.lab.chromium.with(|sidecar| {
        sidecar.pages.insert(
            Api::url(path),
            json!({
                "status": 503,
                "title": "Service Unavailable",
                "headers": [{ "name": "content-type", "value": "text/html" }],
                "dom_html": "<html><head><title>Service Unavailable</title></head><body><h1>503</h1></body></html>",
            }),
        );
    });
}

#[tokio::test]
async fn a_crawl_waits_for_an_enforced_robots_txt_and_reads_on_where_it_is_only_reported() {
    let crawl = json!({
        "type": "crawl",
        "seeds": [Api::url("/")],
        "use_sitemaps": true,
        "max_depth": 0,
        "defaults": { "level": 3, "behavior": { "scroll_depth": 0, "dwell_ms": 1000 } },
    });

    // Enforced, and the file cannot be had: nothing of the origin is asked
    // for, not the sitemap either. The crawl waits until the file is asked
    // for again, in nobody's hands, and says what it waits for.
    let mut api = Api::start_with(3, 155, ENFORCED, quick).await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl, Scope::Fetch]).await;
    show_down(&api, "/robots.txt");
    show(&api, "/", &article("Home", &[]), &[]);
    let reply = api.post(&token, "/v1/jobs", &crawl).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();
    let paused = api
        .job_until(&token, &id, |job| job["state"] == "paused")
        .await;
    assert_eq!(paused["paused"]["reason"], "robots_unavailable", "{paused}");
    assert!(paused["paused"]["until"].is_string());
    assert_eq!(
        paused["crawl"]["sitemaps"],
        json!([{ "site": "kage.test", "url": Api::url("/robots.txt"), "state": "waiting", "urls": 0 }])
    );
    assert_eq!(paused["items"]["total"], 0);
    assert_eq!(paths(&api), ["/robots.txt"]);
    // A fetch of the origin is told the same, with the time to come back.
    let fetched = api
        .post(
            &token,
            "/v1/fetch",
            &json!({ "url": Api::url("/"), "level": 3 }),
        )
        .await
        .json();
    assert_eq!(fetched["outcome"], "robots_denied");
    assert_eq!(fetched["reason"], "robots_unavailable");
    assert!(fetched["retry_at"].is_string());
    assert_eq!(fetched["robots"]["fetched"], false);
    assert_eq!(paths(&api), ["/robots.txt"]);
    let cancelled = api
        .post(&token, &format!("/v1/jobs/{id}/cancel"), &json!({}))
        .await;
    assert_eq!(cancelled.status, StatusCode::OK, "{:?}", cancelled.json());
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "cancelled", "{done}");
    work.stop().await;
    api.shut_down().await;

    // Only reported, and there is no file: everything is allowed, the
    // guess takes the place of what a file would have named, and the crawl
    // reads its page.
    let reported = ENFORCED.replace("robots: enforce", "robots: report");
    let mut api = Api::start_with(3, 155, &reported, quick).await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl, Scope::Fetch]).await;
    api.lab.chromium.with(|sidecar| {
        sidecar.pages.insert(
            Api::url("/robots.txt"),
            json!({ "status": 404, "title": "Not found", "dom_html": "<html><body><h1>Not found</h1></body></html>" }),
        );
        sidecar.pages.insert(
            Api::url("/sitemap.xml"),
            json!({
                "title": "",
                "dom_html": "<html><body><pre>a sitemap</pre></body></html>",
                "raw_body": {
                    "data": format!(
                        "<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\"><url><loc>{}</loc></url></urlset>",
                        Api::url("/only")
                    ),
                    "encoding": "utf8", "bytes": 120, "truncated": false,
                },
            }),
        );
    });
    show(&api, "/", &article("Home", &[]), &[]);
    show(&api, "/only", &article("Only", &[]), &[]);
    let reply = api.post(&token, "/v1/jobs", &crawl).await;
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(
        done["crawl"]["sitemaps"],
        json!([
            { "site": "kage.test", "url": Api::url("/robots.txt"), "state": "missing", "urls": 0 },
            { "site": "kage.test", "url": Api::url("/sitemap.xml"), "state": "read", "urls": 1 },
        ])
    );
    let asked = navigated(&api);
    let order: Vec<&str> = asked.iter().map(|(path, _)| path.as_str()).collect();
    assert_eq!(order[..2], ["/robots.txt", "/sitemap.xml"]);
    let mut pages: Vec<&str> = order[2..].to_vec();
    pages.sort_unstable();
    assert_eq!(pages, ["/", "/only"]);
    // One scout for both files, and it read neither page.
    assert_eq!(asked[0].1, asked[1].1);
    assert!(asked[2..].iter().all(|(_, window)| *window != asked[0].1));
    // Every page's result says that the file was asked for and allows it.
    for item in api.job_items(&token, &id).await {
        let result = api
            .get(
                &token,
                &format!("/v1/results/{}", item["request_id"].as_str().unwrap()),
            )
            .await
            .json();
        assert_eq!(result["robots"]["fetched"], true, "{result}");
        assert_eq!(result["robots"]["allowed"], true);
    }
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
/// a site that sends real bytes: the `robots.txt` a level 0 crawl asks for
/// first is kept as the site sent it and enforced at every level, the
/// sitemap it names is read, and a page is read in the encoding it
/// declares, by its header or by its `<meta>`, so that its title, its text
/// and its links are what it says.
#[tokio::test]
async fn at_level_zero_the_plain_clients_files_are_read_and_its_pages_decoded() {
    let mut api = Api::start_with(3, 155, ENFORCED, quick).await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl, Scope::Fetch]).await;
    let file = format!(
        "User-agent: *\nDisallow: /private\nCrawl-delay: 1\nSitemap: {}\n",
        Api::url("/maps/pages.xml")
    );
    serve(&api, "/robots.txt", "text/plain", file.clone()).await;
    serve(
        &api,
        "/maps/pages.xml",
        "application/xml",
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
             <urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\
             <url><loc>{}</loc></url><url><loc>{}</loc></url></urlset>",
            Api::url("/only"),
            Api::url("/private/listed"),
        ),
    )
    .await;
    let words = (0..120)
        .map(|n| format!("wort{n}"))
        .collect::<Vec<_>>()
        .join(" ");
    // The home page in ISO-8859-1, declared by its header: a link to a page
    // whose name is not ASCII, and one to a page the file disallows.
    serve(
        &api,
        "/",
        "text/html; charset=iso-8859-1",
        latin1(&format!(
            "<!doctype html><html><head><title>Café</title></head><body><article>\
             <h1>Café Müller</h1><p>Straße München {words}</p>\
             <p><a href=\"/für\">für</a> <a href=\"/private/ledger\">ledger</a></p>\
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
    for private in ["/private/ledger", "/private/listed"] {
        serve(
            &api,
            private,
            "text/html; charset=utf-8",
            article("Private", &[]),
        )
        .await;
    }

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

    // The file first, then the sitemap it names, then the pages it allows;
    // nobody's browser was asked for anything.
    let asked = asked_over_http(&api).await;
    assert_eq!(asked[..2], ["/robots.txt", "/maps/pages.xml"], "{asked:?}");
    let mut pages: Vec<&str> = asked[2..].iter().map(String::as_str).collect();
    pages.sort_unstable();
    assert_eq!(pages, ["/", "/f%C3%BCr", "/only"]);
    assert_eq!(paths(&api), Vec::<String>::new());
    assert_eq!(
        done["crawl"]["sitemaps"],
        json!([
            { "site": "kage.test", "url": Api::url("/robots.txt"), "state": "read", "urls": 1 },
            { "site": "kage.test", "url": Api::url("/maps/pages.xml"), "state": "read", "urls": 2 },
        ])
    );
    assert_eq!(done["crawl"]["skipped"]["robots_denied"], 2, "{done}");
    // What is kept of the file is what the site sent (F99: it was empty).
    let kept: Vec<Option<String>> = sqlx::query_scalar("SELECT body FROM robots_cache")
        .fetch_all(api.lab.store().pool())
        .await
        .unwrap();
    assert_eq!(kept, [Some(file)]);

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
        assert_eq!(result["robots"]["allowed"], true, "{at}");
        assert_eq!(result["robots"]["crawl_delay"], 1.0, "{at}");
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
            assert_eq!(links, [Api::url("/f%C3%BCr"), Api::url("/private/ledger")]);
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

    // The file a level 0 crawl read first is enforced at every level: a
    // page it disallows is not asked for, of the site or of a browser.
    for level in [0, 3] {
        let denied = api
            .post(
                &token,
                "/v1/fetch",
                &json!({ "url": Api::url("/private/elsewhere"), "level": level }),
            )
            .await
            .json();
        assert_eq!(denied["outcome"], "robots_denied", "{denied}");
        assert_eq!(denied["robots"]["matched_rule"], "Disallow: /private");
    }
    assert_eq!(asked_over_http(&api).await.len(), asked.len());
    assert_eq!(paths(&api), Vec::<String>::new());

    // The host with the DNS root's dot is the same site (F104): the page is
    // asked for without it, under the file that is kept, which is not asked
    // for again.
    let dotted = Api::url("/only").replacen("shop.kage.test", "shop.kage.test.", 1);
    let read = api
        .post(&token, "/v1/fetch", &json!({ "url": dotted, "level": 0 }))
        .await
        .json();
    assert_eq!(read["outcome"], "ok", "{read}");
    assert_eq!(read["final_url"], Api::url("/only"));
    assert_eq!(read["robots"]["fetched"], true);
    let asked_now = asked_over_http(&api).await;
    assert_eq!(asked_now.len(), asked.len() + 1);
    assert_eq!(asked_now.last().map(String::as_str), Some("/only"));
    assert_eq!(
        asked_now
            .iter()
            .filter(|path| *path == "/robots.txt")
            .count(),
        1
    );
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

/// Every file a `robots.txt` names counts towards `crawl.max_sitemaps`; the
/// `robots.txt` of the seed's origin, which the crawl lists by itself, does
/// not count there.
#[tokio::test]
async fn a_crawl_asks_for_as_many_files_of_a_robots_txt_as_it_may() {
    let mut api = Api::start_with(3, 155, ENFORCED, |config| {
        quick(config);
        config.crawl.max_sitemaps = 2;
    })
    .await;
    let named = ["/maps/robots.txt", "/maps/a.xml", "/maps/b.xml"];
    let lines: String = named
        .iter()
        .map(|path| format!("Sitemap: {}\n", Api::url(path)))
        .collect::<Vec<_>>()
        .concat();
    serve(&api, "/robots.txt", "text/plain", lines).await;
    let home = article("Home", &[]);
    serve(&api, "/", "text/html; charset=utf-8", home).await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let body = json!({
        "type": "crawl", "seeds": [Api::url("/")], "use_sitemaps": true,
        "defaults": { "level": 0 },
    });
    let reply = api.post(&token, "/v1/jobs", &body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();
    let done = api
        .job_until(&token, &id, |job| job["finished_at"].is_string())
        .await;
    let listed: Vec<_> = done["crawl"]["sitemaps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["url"].as_str().unwrap().to_owned())
        .collect();
    let expected = ["/robots.txt", named[0], named[1]].map(Api::url);
    assert_eq!(listed, expected, "{done}");
    work.stop().await;
    api.shut_down().await;
}

/// QA round one's crawl-01 (F118) and crawl-05 (F119), through the plain
/// client of level 0: a crawl takes links from HTML only, never from the
/// escaped quotes of a JSON body, a plain file or an XML file, which a
/// browser shows as text; and where the site's robots.txt is enforced, a
/// sitemap the file disallows is not asked for, whether a `Sitemap:` line
/// names it or it is the guess, and `crawl.sitemaps` says why.
#[tokio::test]
async fn a_crawl_takes_links_from_html_only_and_asks_for_no_sitemap_the_file_disallows() {
    let mut api = Api::start_with(3, 155, ENFORCED, quick).await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl, Scope::Fetch]).await;
    let file = format!(
        "User-agent: *\nDisallow: /maps/hidden\nSitemap: {}\nSitemap: {}\n",
        Api::url("/maps/hidden.xml"),
        Api::url("/maps/pages.xml")
    );
    serve(&api, "/robots.txt", "text/plain", file).await;
    let urlset = |paths: &[&str]| {
        let urls: String = paths
            .iter()
            .map(|path| format!("<url><loc>{}</loc></url>", Api::url(path)))
            .collect::<Vec<_>>()
            .concat();
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
             <urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">{urls}</urlset>"
        )
    };
    serve(
        &api,
        "/maps/pages.xml",
        "application/xml",
        urlset(&["/only"]),
    )
    .await;
    serve(
        &api,
        "/maps/hidden.xml",
        "application/xml",
        urlset(&["/secret"]),
    )
    .await;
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
    for page in [
        "/only",
        "/secret",
        "/fromjson",
        "/fromtxt",
        "/fromxml",
        "/fromuntyped",
    ] {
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
    // The file, the sitemap it names and allows; never the one it
    // disallows, nor the page only that one names.
    assert_eq!(asked[..2], ["/robots.txt", "/maps/pages.xml"], "{asked:?}");
    let mut pages: Vec<&str> = asked[2..].iter().map(String::as_str).collect();
    pages.sort_unstable();
    assert_eq!(
        pages,
        ["/", "/json", "/only", "/txt", "/untyped", "/xml"],
        "{asked:?}"
    );
    assert_eq!(
        done["crawl"]["sitemaps"],
        json!([
            { "site": "kage.test", "url": Api::url("/robots.txt"), "state": "read", "urls": 2 },
            { "site": "kage.test", "url": Api::url("/maps/hidden.xml"), "state": "robots_denied", "urls": 0 },
            { "site": "kage.test", "url": Api::url("/maps/pages.xml"), "state": "read", "urls": 1 },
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

/// An address of the other host of the lab's site (crawl-03).
fn on_maps(path: &str) -> String {
    format!("http://maps.kage.test{path}")
}

/// A mock that answers on one host of the lab's site only.
fn on_host(host: &str, at: &str, answer: ResponseTemplate) -> Mock {
    Mock::given(method("GET"))
        .and(path(at))
        .and(header_regex(
            "host",
            &format!("^{}(:|$)", host.replace('.', "\\.")),
        ))
        .respond_with(answer)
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

/// QA round three's crawl-03 world: the seed host's robots.txt names an
/// index on its host and a sitemap on `maps.kage.test`; the index names two
/// sitemaps there. The other host's own file answers `maps_robots`, and
/// when it is read it disallows `/m/blocked`.
async fn two_hosts_of_one_site(api: &Api, maps_robots: ResponseTemplate) {
    let ok = |content_type: &str, body: String| {
        ResponseTemplate::new(200).set_body_raw(body.into_bytes(), content_type)
    };
    let mocks = [
        on_host(
            "shop.kage.test",
            "/robots.txt",
            ok(
                "text/plain",
                format!(
                    "User-agent: *\nDisallow: /nothing-here\nSitemap: {}\nSitemap: {}\n",
                    Api::url("/maps/index.xml"),
                    on_maps("/m/blocked-line.xml")
                ),
            ),
        ),
        on_host("maps.kage.test", "/robots.txt", maps_robots),
        on_host(
            "shop.kage.test",
            "/maps/index.xml",
            ok(
                "application/xml",
                format!(
                    "<?xml version=\"1.0\"?><sitemapindex xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\
                     <sitemap><loc>{}</loc></sitemap><sitemap><loc>{}</loc></sitemap></sitemapindex>",
                    on_maps("/m/blocked-child.xml"),
                    on_maps("/m/ok-child.xml")
                ),
            ),
        ),
        on_host(
            "maps.kage.test",
            "/m/ok-child.xml",
            ok("application/xml", urlset(&[on_maps("/m/page")])),
        ),
        on_host(
            "maps.kage.test",
            "/m/blocked-line.xml",
            ok("application/xml", urlset(&[on_maps("/m/from-line")])),
        ),
        on_host(
            "maps.kage.test",
            "/m/blocked-child.xml",
            ok("application/xml", urlset(&[on_maps("/m/from-child")])),
        ),
        on_host(
            "shop.kage.test",
            "/",
            ok("text/html; charset=utf-8", article("Home", &[])),
        ),
        on_host(
            "maps.kage.test",
            "/m/page",
            ok("text/html; charset=utf-8", article("Page", &[])),
        ),
    ];
    for mock in mocks {
        mock.mount(&api.lab.site).await;
    }
    // The other host of the site is served by the same server.
    for proxy in &api.lab.proxies {
        proxy.route("maps.kage.test:80", *api.lab.site.address());
    }
}

/// What the lab's site was asked for, in order: host and path.
async fn asked_by_host(api: &Api) -> Vec<String> {
    api.lab
        .site
        .received_requests()
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|request| {
            let host = request
                .headers
                .get("host")
                .and_then(|host| host.to_str().ok())
                .unwrap_or_default()
                .split(':')
                .next()
                .unwrap_or_default()
                .to_owned();
            format!("{host}{}", request.url.path())
        })
        .collect()
}

/// The crawl of crawl-03's world, at level 0 with its sitemaps.
fn two_hosts_crawl() -> Value {
    json!({
        "type": "crawl",
        "seeds": [Api::url("/")],
        "use_sitemaps": true,
        "max_depth": 1,
        "defaults": { "level": 0 },
    })
}

/// QA round three's crawl-03: where the site's robots.txt is enforced, a
/// sitemap on another host of the site (a `Sitemap:` line, an index's
/// child) is not asked for before that host's own file is read, nor at all
/// when that file disallows it; it is listed `robots_denied`. The seed
/// host's file read first was no answer for the other host's.
#[tokio::test]
async fn a_sitemap_on_another_host_of_the_site_waits_for_that_hosts_robots_txt() {
    let mut api = Api::start_with(3, 155, ENFORCED, quick).await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl, Scope::Fetch]).await;
    two_hosts_of_one_site(
        &api,
        ResponseTemplate::new(200)
            .set_body_raw("User-agent: *\nDisallow: /m/blocked\n", "text/plain"),
    )
    .await;
    let reply = api.post(&token, "/v1/jobs", &two_hosts_crawl()).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");

    let asked = asked_by_host(&api).await;
    // The other host's file before anything of that host, and never what it
    // disallows.
    let file = asked
        .iter()
        .position(|seen| seen == "maps.kage.test/robots.txt")
        .unwrap_or_else(|| panic!("the other host's robots.txt was not read: {asked:?}"));
    let first_of_maps = asked
        .iter()
        .position(|seen| seen.starts_with("maps.kage.test/"))
        .unwrap();
    assert_eq!(first_of_maps, file, "{asked:?}");
    for never in [
        "maps.kage.test/m/blocked-line.xml",
        "maps.kage.test/m/blocked-child.xml",
        "maps.kage.test/m/from-line",
        "maps.kage.test/m/from-child",
    ] {
        assert!(
            !asked.iter().any(|seen| seen == never),
            "{never}: {asked:?}"
        );
    }
    assert!(
        asked.iter().any(|seen| seen == "maps.kage.test/m/page"),
        "{asked:?}"
    );
    let states: std::collections::BTreeMap<String, String> = done["crawl"]["sitemaps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|one| {
            (
                one["url"].as_str().unwrap().to_owned(),
                one["state"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        states[&on_maps("/m/blocked-line.xml")],
        "robots_denied",
        "{states:?}"
    );
    assert_eq!(
        states[&on_maps("/m/blocked-child.xml")],
        "robots_denied",
        "{states:?}"
    );
    assert_eq!(states[&on_maps("/m/ok-child.xml")], "read", "{states:?}");
    work.stop().await;
    api.shut_down().await;
}

/// The review of crawl-03: where the other host's robots.txt cannot be had
/// (503) under `enforce`, nothing of that host is asked for: its sitemaps
/// wait with the site for the file, as the seed's own origin's do. Nothing
/// known of the file had let the sitemaps go at once.
#[tokio::test]
async fn a_sitemap_on_another_host_waits_while_that_hosts_robots_txt_cannot_be_had() {
    let mut api = Api::start_with(3, 155, ENFORCED, quick).await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl, Scope::Fetch]).await;
    two_hosts_of_one_site(&api, ResponseTemplate::new(503)).await;
    let reply = api.post(&token, "/v1/jobs", &two_hosts_crawl()).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();
    // The other host's file is asked for, and then a while goes by.
    let mut asked = Vec::new();
    for _ in 0..200 {
        asked = asked_by_host(&api).await;
        if asked.iter().any(|seen| seen == "maps.kage.test/robots.txt") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        asked.iter().any(|seen| seen == "maps.kage.test/robots.txt"),
        "{asked:?}"
    );
    tokio::time::sleep(Duration::from_secs(3)).await;
    let asked = asked_by_host(&api).await;
    let of_maps: Vec<&String> = asked
        .iter()
        .filter(|seen| seen.starts_with("maps.kage.test/") && !seen.ends_with("/robots.txt"))
        .collect();
    assert_eq!(of_maps, Vec::<&String>::new(), "{asked:?}");
    let job = api.get(&token, &format!("/v1/jobs/{id}")).await.json();
    assert_ne!(job["state"], "succeeded", "{job}");
    let cancelled = api
        .post(&token, &format!("/v1/jobs/{id}/cancel"), &json!({}))
        .await;
    assert_eq!(cancelled.status, StatusCode::OK, "{:?}", cancelled.json());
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

/// QA round three's crawl-04: what a sidecar of before contract 1.13.0
/// hands over of a file (nothing from Chrome, some files from Camoufox) is
/// no body of the result in either engine, though `include` asks for it.
#[tokio::test]
async fn a_file_an_older_sidecar_names_no_download_for_carries_no_body() {
    let mut api = Api::start(1, 155, BROWSER_FAST).await;
    let token = api.key(&[Scope::Fetch]).await;
    let file = "name,value\nalpha,1\n";
    let saved = |raw: Value| {
        json!({
            "status": 200,
            "title": null,
            "headers": [
                { "name": "content-type", "value": "text/csv" },
                { "name": "content-disposition", "value": "attachment; filename=\"report.csv\"" },
            ],
            "error": { "code": "aborted", "message": "page.goto: Download is starting", "net_error": null },
            "dom_html": null,
            "raw_body": raw,
        })
    };
    api.lab.chromium.with(|sidecar| {
        // As Camoufox reports it: the file's bytes.
        sidecar.pages.insert(
            Api::url("/report.csv"),
            saved(json!({ "data": file, "encoding": "utf8", "bytes": file.len(), "truncated": false })),
        );
        // As Chrome reports it: nothing.
        sidecar
            .pages
            .insert(Api::url("/chrome.csv"), saved(Value::Null));
    });
    for path in ["/report.csv", "/chrome.csv"] {
        let asked = json!({
            "url": Api::url(path), "level": 2, "max_retries": 0, "include": ["raw", "headers"],
        });
        let got = api.post(&token, "/v1/fetch", &asked).await.json();
        assert_eq!(
            (&got["outcome"], &got["status"], &got["reason"]),
            (&json!("ok"), &json!(200), &json!("download")),
            "{path}: {got}"
        );
        assert_eq!(got["raw_body"], Value::Null, "{path}: {got}");
        assert_eq!(got["artifacts"].get("raw_body"), None, "{path}: {got}");
        let stored = api
            .get(
                &token,
                &format!("/v1/results/{}", got["id"].as_str().unwrap()),
            )
            .await
            .json();
        assert_eq!(stored["raw_body"], Value::Null, "{path}, stored: {stored}");
        assert_eq!(
            stored["artifacts"].get("raw_body"),
            None,
            "{path}: {stored}"
        );
    }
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
