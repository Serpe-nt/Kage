//! Every fetch path for real, one layer below the compose stack (spec §8,
//! §9, §10, §25): the scheduler over Postgres, the real executor, kage-http
//! through the forwarder and a stand-in provider proxy to a site, mock
//! sidecars that answer the contract, personas whose browser major has an
//! http profile (chromium 149 with `chrome_149`), and the plain client.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::too_many_lines)]

mod common;

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use common::lab::{FAST, HIDDEN, Lab, OnFlow, SITE, article, cookie, user_agent};
use common::proxy::{PROXY_PASS, PROXY_USER, TestProxy, basic};
use kage_core::alert::{Alert, AlertKind, AlertSeverity, AlertSink};
use kage_core::config::DEFAULT_PLAIN_USER_AGENT;
use kage_core::domain::{
    BreakerState, ClaimedOs, CoolingReason, Engine, Exit, HealthFailure, IDLE_DOMAIN, Level,
    Persona, PersonaState, ProxyState, Render, SubjectKind,
};
use kage_core::ids::{AttemptId, PersonaId, ProxyId};
use kage_core::outcome::Outcome;
use kage_core::persona::{dwell, pacing_factor};
use kage_core::schedule::breaker::{Admission, BreakerRules};
use kage_core::schedule::budget::{BudgetLevel, BudgetRules};
use kage_core::schedule::planner::Refusal;
use kage_core::schedule::politeness::Courtesy;
use kage_core::schedule::queue::Priority;
use kage_persona::manager::{
    REASON_DECLARATION_CHANGED, REASON_EXIT_SHARED, REASON_OPERATOR, REASON_PROXY_RETIRED,
    REASON_REGENERATED,
};
use kage_persona::{BrowserGate, Via};
use kage_proxy::machine::{ExitObservation, ProbeReport};
use kage_scheduler::forwarder::RouteRefusal;
use kage_scheduler::pipeline::JobFetch;
use kage_scheduler::pipeline::attempt_seed;
use kage_scheduler::{
    Arrival, Backend, Bandwidth, FetchOrder, FetchReport, FlowPlan, Ledger, PoolRoutes, Reached,
    Routes, StoreLedger,
};
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use uuid::Uuid;
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

/// A page in a persona's browser, as a person (level 3).
fn get(path: &str) -> FetchOrder {
    FetchOrder::get(Lab::url(path), Priority::Sync)
}

/// A page at `level`.
fn at(level: Level, path: &str) -> FetchOrder {
    FetchOrder { level, ..get(path) }
}

/// A page on a persona's http path (level 1).
fn http(path: &str) -> FetchOrder {
    at(Level::Emulated, path)
}

/// The tab the reader's pages share, as a crawl names it (F96).
const CRAWL_TAB: &str = "crawl-0199c1f4";

/// A page the persona reaches from `holder`, a page it has been reading,
/// as a page of a crawl: in the crawl's tab.
fn get_from(path: &str, holder: &str) -> FetchOrder {
    FetchOrder {
        arrival: Some(Arrival::Link {
            from: Lab::url(holder),
            max_backs: 3,
        }),
        tab: Some(CRAWL_TAB.to_owned()),
        ..get(path)
    }
}

/// The same on the http path.
fn http_from(path: &str, holder: &str) -> FetchOrder {
    FetchOrder {
        level: Level::Emulated,
        ..get_from(path, holder)
    }
}

fn page(title: &str) -> ResponseTemplate {
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/html; charset=utf-8")
        .set_body_string(article(title))
}

async fn serve(lab: &Lab, at: &str, response: ResponseTemplate) {
    Mock::given(method("GET"))
        .and(path(at))
        .respond_with(response)
        .mount(&lab.site)
        .await;
}

fn persona_of(lab: &Lab, id: PersonaId) -> Persona {
    lab.personas
        .iter()
        .find(|persona| persona.id == id)
        .cloned()
        .expect("a persona of this lab")
}

fn header(request: &wiremock::Request, name: &str) -> Option<String> {
    request
        .headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

/// The `Referer` the site received with the first request for `at`.
async fn referer_at(lab: &Lab, at: &str) -> Option<String> {
    header(&lab.received(at).await[0], "referer")
}

/// A page a Cloudflare WAF answers with.
fn waf_block() -> Value {
    json!({
        "status": 403,
        "title": "Attention Required! | Cloudflare",
        "dom_html": "<html><head><title>Attention Required! | Cloudflare</title></head>\
                     <body><h1>Sorry, you have been blocked</h1>\
                     <p>You are unable to access this site. Cloudflare Ray ID: 8f1</p></body></html>",
    })
}

#[tokio::test]
async fn the_http_path_leaves_through_the_forwarder_and_the_personas_own_proxy() {
    let mut lab = Lab::start(2, 149, FAST).await;
    serve(
        &lab,
        "/page",
        page("The shop").insert_header("set-cookie", "sid=abc; Path=/"),
    )
    .await;
    serve(&lab, "/next", page("The next page")).await;

    let report = lab.pipeline.fetch(http("/page")).await.unwrap();

    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    let [attempt] = report.attempts.as_slice() else {
        panic!("one attempt, not {:?}", report.attempts);
    };
    assert_eq!(attempt.render, Render::Http);
    assert_eq!(attempt.status, Some(200));
    assert_eq!(attempt.exit, None);
    let persona = persona_of(&lab, attempt.persona_id.unwrap());
    assert_eq!(attempt.engine, Some(persona.engine));
    assert_eq!(
        attempt.seed,
        Some(attempt_seed(&persona.seed, report.request, 1))
    );
    let fetched = report.last.as_ref().unwrap().fetched.as_ref().unwrap();
    assert!(fetched.text().contains("<h1>The shop</h1>"));

    // The site saw the persona: its User-Agent and its languages.
    let received = lab.received("/page").await;
    assert_eq!(received.len(), 1);
    assert_eq!(
        header(&received[0], "user-agent"),
        Some(persona.user_agent.clone())
    );
    assert!(persona.user_agent.contains("Chrome/149."));
    assert!(
        header(&received[0], "accept-language")
            .unwrap()
            .starts_with("de-DE")
    );
    assert_eq!(header(&received[0], "referer"), None);

    // It left through that persona's own proxy, with the provider's
    // credentials added by the forwarder; the other proxy saw nothing.
    let own = lab.proxy_of(&persona);
    let plain = own.plain();
    assert_eq!(plain.len(), 1);
    assert_eq!(plain[0].target, format!("http://{SITE}/page"));
    assert_eq!(
        plain[0].header("proxy-authorization"),
        Some(basic(PROXY_USER, PROXY_PASS))
    );
    for other in lab.proxies.iter().filter(|proxy| proxy.addr != own.addr) {
        assert_eq!(other.seen().len(), 0);
    }
    assert_eq!(own.refused(), 0);

    // Every byte was counted, toward the site, and it is what the
    // provider's proxy received and sent.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let counted = lab.forwarder.meter().drain();
    assert_eq!(counted.len(), 1, "{counted:?}");
    assert_eq!(counted[0].persona, Some(persona.id));
    assert_eq!(counted[0].egress, Exit::Pool);
    assert_eq!(counted[0].domain, SITE);
    assert_eq!((counted[0].bytes_up, counted[0].bytes_down), own.bytes());
    assert!(counted[0].bytes_down > fetched.body.len() as u64);

    // Everything about it is in the store.
    let store = lab.store();
    let request = store.requests().get(report.request).await.unwrap().unwrap();
    assert_eq!(request.outcome, Some(Outcome::Ok));
    assert_eq!(request.domain, SITE);
    assert_eq!(request.level, Level::Emulated);
    let attempts = store
        .attempts()
        .list_for_request(report.request)
        .await
        .unwrap();
    // (The store keeps microseconds; everything else is as reported.)
    assert_eq!(attempts.len(), 1);
    assert_eq!(attempts[0].id, attempt.id);
    assert_eq!(attempts[0].persona_id, Some(persona.id));
    assert_eq!(attempts[0].outcome, Outcome::Ok);
    assert_eq!(attempts[0].seed, attempt.seed);
    assert_eq!(attempts[0].timing, attempt.timing);
    let result = store
        .results()
        .get_by_request(report.request)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.id, report.result);
    assert_eq!(result.status, Some(200));
    let facts = lab.backend.facts(SITE).await.unwrap();
    let state = &facts.states[&persona.id];
    assert_eq!(state.requests_today, 1);
    assert_eq!(state.last_outcome, Some(Outcome::Ok));
    assert_eq!(facts.breaker, None);
    // The proxy just carried a page: its next health probe can wait.
    assert!(lab.pool.last_traffic(persona.proxy_id).is_some());

    // The next page of the visit is the same persona's, arrives from the
    // page before it, and brings the cookie the site set.
    let next = lab.pipeline.fetch(http("/next")).await.unwrap();
    assert_eq!(next.outcome, Outcome::Ok);
    assert_eq!(next.attempts[0].persona_id, Some(persona.id));
    let received = lab.received("/next").await;
    assert_eq!(
        header(&received[0], "referer"),
        Some(format!("http://{SITE}/page"))
    );
    assert_eq!(header(&received[0], "cookie"), Some("sid=abc".to_owned()));
    // Its own pace: not before the shortest gap of the profile at the
    // pace of the fastest persona.
    let gap = next.attempts[0].started_at - attempt.started_at;
    assert!(gap >= jiff::SignedDuration::from_millis(240), "{gap}");
    lab.shut_down().await;
}

/// F32: a script's request that a browser would preflight, through the
/// scheduler. The site's answer to the preflight decides: permission lets the
/// request go, a refusal ends the attempt for good with a reason, and a rate
/// limit is one, as it would be on the request itself.
#[tokio::test]
async fn a_scripts_preflight_decides_what_becomes_of_its_attempt() {
    let mut lab = Box::pin(Lab::start_with(1, 155, FAST, |config| {
        config.personas.mix = vec![kage_core::persona::mix::MixEntry {
            engine: Engine::Firefox,
            os: ClaimedOs::Windows,
            weight: 1,
        }];
    }))
    .await;
    let permitted = ResponseTemplate::new(204)
        .insert_header("access-control-allow-origin", "http://www.kage.test")
        .insert_header("access-control-allow-headers", "x-requested-with");
    for (at, answer) in [
        ("/open", permitted),
        ("/closed", ResponseTemplate::new(403)),
        ("/busy", ResponseTemplate::new(429)),
    ] {
        Mock::given(method("OPTIONS"))
            .and(path(at))
            .respond_with(answer)
            .mount(&lab.site)
            .await;
        serve(&lab, at, ResponseTemplate::new(200).set_body_string("{}")).await;
    }
    let ask = |at: &str| FetchOrder {
        kind: kage_http::RequestKind::Fetch,
        headers: vec![
            ("Referer".to_owned(), "http://www.kage.test/list".to_owned()),
            ("X-Requested-With".to_owned(), "XMLHttpRequest".to_owned()),
        ],
        engines: vec![Engine::Firefox],
        max_retries: Some(0),
        ..http(at)
    };
    let methods = async |at: &str| {
        let received = lab.received(at).await;
        received
            .iter()
            .map(|request| request.method.to_string())
            .collect::<Vec<_>>()
    };

    let open = lab.pipeline.fetch(ask("/open")).await.unwrap();
    assert_eq!(open.outcome, Outcome::Ok, "{:?}", open.reason);
    assert_eq!(methods("/open").await, ["OPTIONS", "GET"]);

    let closed = lab.pipeline.fetch(ask("/closed")).await.unwrap();
    assert_eq!(closed.outcome, Outcome::ProviderError);
    assert_eq!(closed.reason.as_deref(), Some("cors_refused"));
    assert_eq!(closed.attempts[0].status, Some(403));
    assert_eq!(methods("/closed").await, ["OPTIONS"]);

    let busy = lab.pipeline.fetch(ask("/busy")).await.unwrap();
    assert_eq!(busy.outcome, Outcome::RateLimited, "{:?}", busy.reason);
    assert_eq!(methods("/busy").await, ["OPTIONS"]);
    lab.shut_down().await;
}

/// #76's review: what the http path earned goes into a browser whose
/// context is busy with another operation once that operation is over;
/// the cookies were left behind with a warning, and the page asked for
/// without them.
#[tokio::test]
async fn the_http_paths_cookies_wait_for_a_busy_context() {
    let mut lab = Lab::start(1, 149, FAST).await;
    serve(
        &lab,
        "/start",
        page("The shop").insert_header("set-cookie", "pre=1; Path=/"),
    )
    .await;
    let start = lab.pipeline.fetch(http("/start")).await.unwrap();
    assert_eq!(start.outcome, Outcome::Ok, "{:?}", start.reason);
    let opened = lab.pipeline.fetch(get("/wall")).await.unwrap();
    assert_eq!(opened.outcome, Outcome::Ok, "{:?}", opened.reason);
    assert_eq!(lab.chromium.with(|sidecar| sidecar.imported.len()), 1);

    // The http path earns it anew, and the context runs something else for
    // 3 s when the next page comes.
    let again = lab.pipeline.fetch(http("/start")).await.unwrap();
    assert_eq!(again.outcome, Outcome::Ok, "{:?}", again.reason);
    let since = std::time::Instant::now();
    lab.chromium.with(|sidecar| {
        let contexts: Vec<String> = sidecar
            .contexts
            .values()
            .map(|(context, _)| context.clone())
            .collect();
        for context in contexts {
            sidecar
                .busy_until
                .insert(context, since + Duration::from_secs(3));
        }
    });
    let report = lab.pipeline.fetch(get("/wall")).await.unwrap();
    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    assert_eq!(report.last.as_ref().unwrap().cookies_to_browser, Some(1));
    let (imported, refused) = lab
        .chromium
        .with(|sidecar| (sidecar.imported.clone(), sidecar.refused_busy.clone()));
    assert_eq!(imported.len(), 2);
    assert_eq!(imported[1]["cookies"][0]["name"], "pre");
    assert_eq!(
        refused.first().map(String::as_str),
        Some("POST state/export")
    );
    lab.shut_down().await;
}

/// F359: a persona's jar the database could not give is an attempt never
/// made (spec §10.1), through the path every level 1 attempt takes: the site
/// is not asked, and the attempt comes again. It ended `http_client`, which
/// is a failure and costs a retry.
#[tokio::test]
async fn an_attempt_whose_jar_the_database_cannot_give_is_never_made() {
    let mut lab = Lab::start(1, 149, FAST).await;
    serve(&lab, "/start", page("The shop")).await;
    // The database refuses the jar once, as one that is starting does.
    sqlx::raw_sql(
        "CREATE SEQUENCE asked;
         ALTER TABLE http_cookies RENAME TO http_cookies_kept;
         CREATE FUNCTION jars() RETURNS SETOF http_cookies_kept LANGUAGE plpgsql AS $$
         BEGIN
             IF nextval('asked') = 1 THEN
                 RAISE EXCEPTION 'the database system is starting up' USING ERRCODE = '57P03';
             END IF;
             RETURN QUERY SELECT * FROM http_cookies_kept;
         END $$;
         CREATE VIEW http_cookies AS SELECT * FROM jars();",
    )
    .execute(lab.db.store.pool())
    .await
    .unwrap();

    let report = lab.pipeline.fetch(http("/start")).await.unwrap();

    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    let reasons: Vec<_> = report
        .attempts
        .iter()
        .map(|attempt| attempt.reason.as_deref())
        .collect();
    assert_eq!(reasons, [Some("store_unavailable"), None]);
    assert_eq!(lab.site.received_requests().await.unwrap().len(), 1);
    lab.shut_down().await;
}

/// F366: the same when the database cannot say which proxy a persona has,
/// which each path asks before anything else. The attempt ended
/// `persona_error`, a failure. The reason is the same for a statement that
/// Postgres ended at the store's limit (F365).
#[tokio::test]
async fn an_attempt_whose_route_the_database_cannot_give_is_never_made() {
    let mut lab = Lab::start(1, 149, FAST).await;
    serve(&lab, "/start", page("The shop")).await;
    // Reads of one proxy are counted, and refused while `refused` says so.
    sqlx::raw_sql(
        "CREATE SEQUENCE asked;
         CREATE TABLE refused (at bigint, code text);
         ALTER TABLE proxies RENAME TO proxies_kept;
         CREATE FUNCTION proxies_read() RETURNS SETOF proxies_kept LANGUAGE plpgsql AS $$
         DECLARE why text; turn bigint;
         BEGIN
             IF current_query() LIKE '%FROM proxies WHERE id = $1' THEN
                 turn := nextval('asked');
                 SELECT code INTO why FROM refused WHERE at = turn;
                 IF why IS NOT NULL THEN
                     RAISE EXCEPTION 'not now' USING ERRCODE = why;
                 END IF;
             END IF;
             RETURN QUERY SELECT * FROM proxies_kept;
         END $$;
         CREATE VIEW proxies AS SELECT * FROM proxies_read();",
    )
    .execute(lab.db.store.pool())
    .await
    .unwrap();

    for (order, code) in [(http("/start"), "57P03"), (get("/start"), "57014")] {
        let asked: i64 = sqlx::query_scalar("SELECT nextval('asked')")
            .fetch_one(lab.db.store.pool())
            .await
            .unwrap();
        sqlx::query("INSERT INTO refused VALUES ($1, $2)")
            .bind(asked + 1)
            .bind(code)
            .execute(lab.db.store.pool())
            .await
            .unwrap();

        let report = lab.pipeline.fetch(order).await.unwrap();

        assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
        let reasons: Vec<_> = report
            .attempts
            .iter()
            .map(|attempt| attempt.reason.as_deref())
            .collect();
        assert_eq!(reasons, [Some("store_unavailable"), None], "{code}");
    }
    lab.shut_down().await;
}

/// The fourth review of #116: a sidecar replaces a worn browser as its
/// context is opened, under the same id and answered as not reused, or,
/// where it ran an operation then, once that ended. Either way the cookies
/// end up in the browser that loads the page; they went into the one that
/// was thrown away, and the page was asked for without them while Kage
/// reported them handed over.
#[tokio::test]
async fn the_http_paths_cookies_go_into_the_browser_that_replaces_a_worn_one() {
    let mut lab = Lab::start(1, 149, FAST).await;
    serve(
        &lab,
        "/start",
        page("The shop").insert_header("set-cookie", "pre=1; Path=/"),
    )
    .await;
    let start = lab.pipeline.fetch(http("/start")).await.unwrap();
    assert_eq!(start.outcome, Outcome::Ok, "{:?}", start.reason);
    let first = lab.pipeline.fetch(get("/wall")).await.unwrap();
    assert_eq!(first.outcome, Outcome::Ok, "{:?}", first.reason);
    let context = lab.chromium.with(|sidecar| {
        let (context, _) = sidecar.contexts.values().next().unwrap();
        context.clone()
    });

    // Worn while nothing ran on it, then worn by an operation the attempt's
    // open found running.
    for busy in [None, Some(Duration::from_secs(2))] {
        let again = lab.pipeline.fetch(http("/start")).await.unwrap();
        assert_eq!(again.outcome, Outcome::Ok, "{:?}", again.reason);
        lab.chromium.with(|sidecar| {
            sidecar.worn.insert(context.clone());
            if let Some(busy) = busy {
                sidecar
                    .busy_until
                    .insert(context.clone(), std::time::Instant::now() + busy);
            }
        });
        let report = lab.pipeline.fetch(get("/wall")).await.unwrap();
        assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
        // It cost the request nothing: one attempt, and the cookies with it.
        assert_eq!(report.attempts.len(), 1, "{:?}", report.attempts);
        assert_eq!(report.last.as_ref().unwrap().cookies_to_browser, Some(1));
        lab.chromium.with(|sidecar| {
            assert!(sidecar.worn.is_empty());
            let navigated = sidecar.navigated.last().unwrap();
            assert_eq!(navigated["context_id"], context);
            assert_eq!(navigated["in_browser"], json!(["pre"]));
            // Kage goes on with the one context it knew, and closes none.
            assert_eq!(sidecar.contexts.len(), 1);
            assert_eq!(sidecar.closed.len(), 0);
        });
    }
    lab.shut_down().await;
}

#[tokio::test]
async fn a_personas_cookies_flow_between_its_http_path_and_its_browser() {
    let mut lab = Lab::start(1, 149, FAST).await;
    serve(
        &lab,
        "/start",
        page("The shop").insert_header("set-cookie", "pre=1; Path=/"),
    )
    .await;
    serve(&lab, "/after", page("Behind the wall")).await;
    // What the browser earns when it loads the page: the clearance. The
    // sidecar is asked for the https form of a page's origin (F326).
    lab.chromium.with(|sidecar| {
        sidecar.cookies.insert(
            format!("https://{SITE}"),
            vec![cookie("cf_clearance", "xyz")],
        );
    });

    // Level 1: the persona's http path, whose jar keeps what the site set.
    let start = lab.pipeline.fetch(http("/start")).await.unwrap();
    assert_eq!(start.outcome, Outcome::Ok, "{:?}", start.reason);
    let persona = persona_of(&lab, start.attempts[0].persona_id.unwrap());

    // Level 3: the same persona's browser, the lab's only one.
    let report = lab.pipeline.fetch(get("/wall")).await.unwrap();
    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    let [attempt] = report.attempts.as_slice() else {
        panic!("one attempt, not {:?}", report.attempts);
    };
    assert_eq!(attempt.render, Render::Browser);
    assert_eq!(attempt.persona_id, Some(persona.id));

    let (opened, navigated, imported, exported) = lab.chromium.with(|sidecar| {
        (
            sidecar.opened.clone(),
            sidecar.navigated.clone(),
            sidecar.imported.clone(),
            sidecar.exported.clone(),
        )
    });
    // The browser was given the forwarder as its proxy, under the
    // persona's own credential: nothing of the provider's enters a
    // sidecar.
    assert_eq!(opened.len(), 1);
    let proxy = &opened[0]["proxy"];
    assert_eq!(
        proxy["server"],
        format!("http://kage:{}", lab.forwarder.local_addr().port())
    );
    assert_eq!(proxy["username"], persona.id.to_string());
    assert_eq!(proxy["password"], lab.tokens.token(persona.id));
    assert!(!opened[0].to_string().contains(PROXY_PASS));

    // Before the page: what the http path had stored for the host went
    // into the browser, which was asked first what it holds itself.
    let last = report.last.as_ref().unwrap();
    assert_eq!(last.cookies_to_browser, Some(1));
    assert_eq!(imported.len(), 1);
    assert_eq!(imported[0]["origin"], format!("https://{SITE}"));
    assert_eq!(imported[0]["cookies"][0]["name"], "pre");
    assert_eq!(imported[0]["cookies"][0]["value"], "1");

    // The page was asked for with the behavior of a person: the persona's
    // own dwell, drawn for this attempt above the policy's floor of two
    // seconds (F59), a scroll depth from the attempt's seed, a wandering
    // pointer, a typed navigation; and with time for a challenge to resolve.
    assert_eq!(navigated.len(), 1);
    let asked = &navigated[0];
    assert_eq!(asked["url"], format!("http://{SITE}/wall"));
    let seed = attempt_seed(&persona.seed, report.request, 1);
    assert_eq!(attempt.seed, Some(seed));
    let behavior = &asked["behavior"];
    assert_eq!(behavior["dwell"], "fixed");
    let stays = u128::from(asked["dwell_ms"].as_u64().unwrap());
    let drawn = dwell::draw(&persona.seed, Duration::from_secs(2), &seed);
    assert_eq!(stays, drawn.as_millis());
    assert!(stays >= 2_000, "{stays}");
    assert_eq!(behavior["wander"], true);
    assert_eq!(behavior["seed"], seed.to_string());
    // Nothing leads to it: the address is typed.
    assert_eq!(behavior.get("entry"), None);
    let depth = behavior["scroll_depth"].as_f64().unwrap();
    assert!((0.6..=0.9).contains(&depth), "{depth}");
    // How long it goes on scrolling is a patience drawn for this attempt
    // from its seed at the persona's pace, and recorded with it: the time
    // to reach the page bounds nothing else (follow-up F44).
    let patience = lab
        .config
        .browser
        .patience
        .draw(pacing_factor(&persona.seed), &seed);
    assert_eq!(
        behavior["patience_ms"].as_u64(),
        u64::try_from(patience.as_millis()).ok()
    );
    let applied = last.behavior.as_ref().unwrap();
    assert_eq!(applied.patience, Some(patience));
    assert_eq!(last.reached, Some(Reached::Typed));
    assert_eq!(asked["challenge_wait_ms"], 15_000);
    assert_eq!(asked["capture"]["dom"], true);
    assert_eq!(
        asked["timeout_ms"].as_u64(),
        u64::try_from(lab.config.browser.timeout.get().as_millis()).ok()
    );

    // After the page: what the browser holds for the host went to the
    // http jar, and the browser stays open for the visit.
    assert_eq!(exported.len(), 2);
    assert_eq!(last.cookies_to_http, Some(2));
    assert_eq!(lab.chromium.with(|sidecar| sidecar.closed.len()), 0);
    assert_eq!(lab.manager.contexts().open(), [persona.id]);

    // The persona's next page goes over the http path again, and carries
    // what its browser earned.
    let after = lab.pipeline.fetch(http("/after")).await.unwrap();
    assert_eq!(after.outcome, Outcome::Ok);
    assert_eq!(after.attempts.len(), 1);
    assert_eq!(after.attempts[0].render, Render::Http);
    assert_eq!(after.attempts[0].persona_id, Some(persona.id));
    let received = lab.received("/after").await;
    let sent = header(&received[0], "cookie").unwrap();
    assert!(sent.contains("cf_clearance=xyz"), "{sent}");
    assert!(sent.contains("pre=1"), "{sent}");
    lab.shut_down().await;
}

#[tokio::test]
async fn the_next_page_of_a_reader_is_a_click_on_the_page_that_holds_its_link() {
    let mut lab = Lab::start(1, 149, FAST).await;
    let url = |path: &str| format!("http://{SITE}{path}");
    let asked = |lab: &Lab, index: usize| {
        lab.chromium
            .with(|sidecar| sidecar.navigated[index]["behavior"]["entry"].clone())
    };
    let reached = |report: &FetchReport| report.last.as_ref().unwrap().reached;

    // The first page: the tab holds nothing, whatever the caller believes
    // the persona has been reading, and the address is typed.
    let first = lab
        .pipeline
        .fetch(get_from("/list", "/home"))
        .await
        .unwrap();
    assert_eq!(first.outcome, Outcome::Ok, "{:?}", first.reason);
    assert_eq!(
        asked(&lab, 0),
        json!({ "from_url": url("/home"), "max_backs": 3 })
    );
    assert_eq!(reached(&first), Some(Reached::Typed));

    // A link of the open page is clicked there.
    let a = lab.pipeline.fetch(get_from("/a", "/list")).await.unwrap();
    assert_eq!(reached(&a), Some(Reached::Link { backs: Some(0) }));
    let deeper = lab
        .pipeline
        .fetch(get_from("/a/notes", "/a"))
        .await
        .unwrap();
    assert_eq!(reached(&deeper), Some(Reached::Link { backs: Some(0) }));
    // A link of a page it read before: it goes back to it, as far as it
    // may, and clicks there.
    let b = lab.pipeline.fetch(get_from("/b", "/list")).await.unwrap();
    assert_eq!(asked(&lab, 3)["from_url"], url("/list"));
    assert_eq!(reached(&b), Some(Reached::Link { backs: Some(2) }));
    // A page the tab no longer holds (the click on /list dropped what
    // came after it): the address is typed, and nothing is said to be a
    // click that was none.
    let gone = lab
        .pipeline
        .fetch(get_from("/c", "/a/notes"))
        .await
        .unwrap();
    assert_eq!(reached(&gone), Some(Reached::Typed));
    // Without a page to arrive from the address is typed, as ever, and
    // so it is when the caller says that nothing leads there.
    let plain = lab.pipeline.fetch(get("/d")).await.unwrap();
    assert_eq!(asked(&lab, 5), Value::Null);
    assert_eq!(reached(&plain), Some(Reached::Typed));
    let typed = FetchOrder {
        arrival: Some(Arrival::Typed),
        ..get("/e")
    };
    let typed = lab.pipeline.fetch(typed).await.unwrap();
    assert_eq!(asked(&lab, 6), Value::Null);
    assert_eq!(reached(&typed), Some(Reached::Typed));
    // All of it was one persona in one window.
    assert_eq!(lab.chromium.with(|sidecar| sidecar.contexts.len()), 1);
    assert_eq!(lab.chromium.with(|sidecar| sidecar.closed.len()), 0);
    lab.shut_down().await;
}

/// No setting is needed for it, and none keeps a persona from it: a later
/// page is come to from the page that holds its link, by the click in a
/// browser and by the `Referer` of that click on the http path.
#[tokio::test]
async fn a_later_page_is_come_to_from_the_page_that_holds_its_link_on_either_path() {
    let mut lab = Lab::start(1, 149, FAST).await;
    let reached = |report: &FetchReport| report.last.as_ref().unwrap().reached;

    let list = get_from("/list", "/home");
    lab.pipeline.fetch(list).await.unwrap();
    let clicked = lab.pipeline.fetch(get_from("/a", "/list")).await.unwrap();
    let entry = lab
        .chromium
        .with(|sidecar| sidecar.navigated[1]["behavior"]["entry"].clone());
    let from = Lab::url("/list").to_string();
    assert_eq!(entry, json!({ "from_url": from, "max_backs": 3 }));
    assert_eq!(reached(&clicked), Some(Reached::Link { backs: Some(0) }));
    lab.shut_down().await;

    let mut lab = Lab::start(1, 149, FAST).await;
    for at in ["/list", "/a"] {
        serve(&lab, at, page(at)).await;
    }
    lab.pipeline.fetch(http("/list")).await.unwrap();
    let asked = lab.pipeline.fetch(http_from("/a", "/list")).await.unwrap();
    assert_eq!(referer_at(&lab, "/list").await, None);
    assert_eq!(referer_at(&lab, "/a").await, Some(from));
    assert_eq!(reached(&asked), Some(Reached::Link { backs: None }));
    lab.shut_down().await;
}

#[tokio::test]
async fn on_the_http_path_the_page_that_holds_the_link_is_the_referer() {
    let mut lab = Lab::start(1, 149, FAST).await;
    for at in ["/list", "/a", "/b", "/c", "/d"] {
        serve(&lab, at, page(at)).await;
    }
    let reached = |report: &FetchReport| report.last.as_ref().unwrap().reached;

    // The first page of a visit is typed: a reader that comes to a site
    // comes from nowhere, whatever the caller names.
    let first = lab
        .pipeline
        .fetch(http_from("/list", "/home"))
        .await
        .unwrap();
    assert_eq!(first.outcome, Outcome::Ok, "{:?}", first.reason);
    assert_eq!(referer_at(&lab, "/list").await, None);
    assert_eq!(reached(&first), Some(Reached::Typed));

    // A later page arrives from the page that holds its link: here the
    // one before it, and then one read earlier, which is not the last.
    let a = lab.pipeline.fetch(http_from("/a", "/list")).await.unwrap();
    assert_eq!(
        referer_at(&lab, "/a").await,
        Some(format!("http://{SITE}/list"))
    );
    assert_eq!(reached(&a), Some(Reached::Link { backs: None }));
    let b = lab.pipeline.fetch(http_from("/b", "/list")).await.unwrap();
    assert_eq!(
        referer_at(&lab, "/b").await,
        Some(format!("http://{SITE}/list"))
    );
    assert_eq!(reached(&b), Some(Reached::Link { backs: None }));
    // Without one it is the page before it, as it was.
    let c = lab.pipeline.fetch(http("/c")).await.unwrap();
    assert_eq!(
        referer_at(&lab, "/c").await,
        Some(format!("http://{SITE}/b"))
    );
    assert_eq!(reached(&c), Some(Reached::Link { backs: None }));
    // A page nothing it read leads to comes from nowhere: no page is
    // named that does not hold its link.
    let typed = FetchOrder {
        arrival: Some(Arrival::Typed),
        ..http("/d")
    };
    let d = lab.pipeline.fetch(typed).await.unwrap();
    assert_eq!(referer_at(&lab, "/d").await, None);
    assert_eq!(reached(&d), Some(Reached::Typed));
    lab.shut_down().await;
}

/// F59: the policy's `min_dwell` bounds the persona's own dwell as it does
/// a request's. The sidecar draws a human dwell with no floor (19 of the
/// first field round's 439 were under the policy's 2 s), so Kage draws it.
#[tokio::test]
async fn the_personas_own_dwell_keeps_to_the_policys_floor_and_does_not_pile_up_there() {
    let rules = "defaults: { pacing: fast, active_hours: ignore, min_dwell: 5s }\n\
                 domains: {}\n";
    let mut lab = Lab::start(1, 149, rules).await;

    for n in 0..24 {
        let order = at(Level::Human, &format!("/page/{n}"));
        let report = lab.pipeline.fetch(order).await.unwrap();
        assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    }

    let asked: Vec<(String, Option<u64>)> = lab.chromium.with(|sidecar| {
        sidecar
            .navigated
            .iter()
            .map(|asked| {
                (
                    asked["behavior"]["dwell"].as_str().unwrap().to_owned(),
                    asked["dwell_ms"].as_u64(),
                )
            })
            .collect()
    });
    assert_eq!(asked.len(), 24);
    let mut dwells: Vec<u64> = asked
        .iter()
        .map(|(mode, dwell)| match dwell {
            Some(dwell) if mode == "fixed" => *dwell,
            _ => panic!("a dwell that no floor bounds: {asked:?}"),
        })
        .collect();
    assert!(
        dwells.iter().all(|dwell| (5_000..=45_000).contains(dwell)),
        "{dwells:?}"
    );
    // Drawn, page by page, and not raised to the floor. Two of 24 draws are
    // the same millisecond by chance in about one run of fifty, and one is
    // the floor's own in one of a thousand: a pile is more than that (F291).
    let at_the_floor = dwells.iter().filter(|dwell| **dwell == 5_000).count();
    assert!(at_the_floor <= 1, "{dwells:?}");
    dwells.sort_unstable();
    dwells.dedup();
    assert!(dwells.len() >= 22, "{dwells:?}");
    lab.shut_down().await;
}

#[tokio::test]
async fn a_block_in_the_browser_closes_it_and_another_persona_comes() {
    let mut lab = Lab::start(3, 149, FAST).await;
    lab.chromium
        .with(|sidecar| sidecar.next_pages.push_back(waf_block()));

    let report = lab.pipeline.fetch(get("/page")).await.unwrap();

    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    assert_eq!(report.attempts.len(), 2);
    let (blocked, served) = (&report.attempts[0], &report.attempts[1]);
    assert_eq!(blocked.outcome, Outcome::Forbidden);
    assert_eq!(blocked.status, Some(403));
    let block = blocked.block.as_ref().unwrap();
    assert_eq!(block.vendor.as_str(), "cloudflare");
    assert_ne!(blocked.persona_id, served.persona_id);

    // The blocked persona left: its window is closed, nothing of the wall
    // was taken along, and it stays away for the policy's cooldown scaled
    // by the signature's confidence.
    let (navigated, closed, exported) = lab.chromium.with(|sidecar| {
        (
            sidecar.navigated.clone(),
            sidecar.closed.clone(),
            sidecar.exported.clone(),
        )
    });
    assert_eq!(navigated.len(), 2);
    assert_eq!(closed, [navigated[0]["context_id"].as_str().unwrap()]);
    assert_eq!(exported.len(), 1);
    assert_eq!(lab.manager.contexts().open(), [served.persona_id.unwrap()]);
    let facts = lab.backend.facts(SITE).await.unwrap();
    let cooldown = Duration::try_from(
        facts.states[&blocked.persona_id.unwrap()]
            .cooldown_until
            .unwrap()
            - blocked.finished_at,
    )
    .unwrap();
    let expected = Duration::from_secs_f64(24.0 * 3600.0 * f64::from(block.confidence));
    assert!(
        cooldown >= expected.mul_f64(0.89) && cooldown <= expected.mul_f64(1.11),
        "{cooldown:?} against {expected:?}"
    );
    assert_eq!(
        facts.states[&served.persona_id.unwrap()].cooldown_until,
        None
    );
    // The breaker counted it, in the store.
    let breaker = lab
        .store()
        .domain_breakers()
        .get(SITE)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(breaker.block_count_1h, 1);
    assert_eq!(breaker.state, BreakerState::Closed);
    // Each attempt asked for its own behavior.
    assert_ne!(
        navigated[0]["behavior"]["seed"],
        navigated[1]["behavior"]["seed"]
    );
    lab.shut_down().await;
}

#[tokio::test]
async fn a_challenge_that_resolves_by_itself_is_the_page_and_one_that_does_not_is_a_block() {
    let mut lab = Lab::start(3, 149, FAST).await;
    let challenge = |resolved: bool| {
        json!({
            "vendors": ["cloudflare"],
            "script_hosts": ["challenges.cloudflare.com"],
            "iframe_hosts": [],
            "interstitial": true,
            "marker": "Just a moment...",
            "resolved": resolved,
            "waited_ms": 4200,
        })
    };
    lab.chromium.with(|sidecar| {
        sidecar
            .next_pages
            .push_back(json!({ "challenge": challenge(true) }));
    });

    let passed = lab.pipeline.fetch(get("/guarded")).await.unwrap();

    // The interstitial went away within the wait: the page behind it.
    assert_eq!(
        passed.outcome,
        Outcome::ChallengePassed,
        "{:?}",
        passed.reason
    );
    assert_eq!(passed.attempts.len(), 1);
    assert_eq!(passed.block, None);
    let waited = lab
        .chromium
        .with(|sidecar| sidecar.navigated[0]["challenge_wait_ms"].clone());
    assert_eq!(waited, lab.config.browser.challenge_wait_ms);

    // One that stays is a block: the persona leaves and another one tries.
    lab.chromium.with(|sidecar| {
        sidecar.next_pages.push_back(json!({
            "status": 403,
            "title": "Just a moment...",
            "dom_html": "<html><head><title>Just a moment...</title></head><body></body></html>",
            "challenge": challenge(false),
        }));
    });
    let failed = lab.pipeline.fetch(get("/guarded")).await.unwrap();
    assert_eq!(failed.outcome, Outcome::Ok, "{:?}", failed.reason);
    assert_eq!(failed.attempts.len(), 2);
    assert_eq!(failed.attempts[0].outcome, Outcome::ChallengeFailed);
    assert_ne!(failed.attempts[0].persona_id, failed.attempts[1].persona_id);
    lab.shut_down().await;
}

#[tokio::test]
async fn a_redirect_chain_that_leaves_for_a_private_address_ends_the_request() {
    let mut lab = Lab::start(2, 149, FAST).await;
    let url = Lab::url("/redirect").to_string();
    lab.chromium.with(|sidecar| {
        sidecar.pages.insert(
            url.clone(),
            json!({
                "final_url": "http://10.0.0.5/admin",
                "redirects": [{ "url": url, "status": 302, "location": "http://10.0.0.5/admin" }],
                "dom_html": "<html><body>router admin</body></html>",
            }),
        );
    });

    let report = lab.pipeline.fetch(get("/redirect")).await.unwrap();

    // The chain is checked after the navigation; no other persona would
    // be led anywhere else.
    assert_eq!(report.outcome, Outcome::SsrfDenied);
    assert_eq!(report.reason.as_deref(), Some("ssrf_denied"));
    assert_eq!(report.attempts.len(), 1);
    let last = report.last.as_ref().unwrap();
    assert_eq!(last.final_url.as_deref(), Some("http://10.0.0.5/admin"));
    // Nothing the page showed is kept, and the window is closed.
    assert_eq!(last.page.as_ref().unwrap().dom_html, None);
    assert_eq!(lab.chromium.with(|sidecar| sidecar.closed.len()), 1);
    let facts = lab.backend.facts(SITE).await.unwrap();
    assert_eq!(
        facts.states[&report.attempts[0].persona_id.unwrap()].cooldown_until,
        None
    );
    lab.shut_down().await;
}

/// The fourth review of #112: a page whose script sent the tab to an address
/// the guard refuses, which never answered, is the guard's refusal for a
/// navigation as for a flow; also where the browser named a failed proxy,
/// which the forwarder's notes may make the site's failure afterwards.
#[tokio::test]
async fn a_page_that_sent_its_tab_to_a_denied_address_in_vain_is_the_guards_refusal() {
    let mut lab = Lab::start(2, 149, FAST).await;
    let refused = "http://10.0.0.5/admin";
    for (path, code, status) in [
        ("/silent", "timeout", json!(200)),
        ("/broken", "proxy_failed", json!(null)),
    ] {
        lab.chromium.with(|sidecar| {
            sidecar.pages.insert(
                Lab::url(path).to_string(),
                json!({
                    "status": status,
                    "unanswered_url": refused,
                    "error": { "code": code, "message": "nothing came", "net_error": null },
                }),
            );
        });

        let report = lab.pipeline.fetch(get(path)).await.unwrap();

        assert_eq!(
            report.outcome,
            Outcome::SsrfDenied,
            "{path}: {:?}",
            report.reason
        );
        assert_eq!(report.attempts.len(), 1, "{path}");
        let last = report.last.as_ref().unwrap();
        assert_eq!(last.final_url.as_deref(), Some(refused), "{path}");
        assert_eq!(last.page.as_ref().unwrap().dom_html, None, "{path}");
        let there = lab.backend.facts("10.0.0.5").await.unwrap();
        assert!(there.states.is_empty(), "{path}: {:?}", there.states);
        assert_eq!(there.breaker, None, "{path}");
    }
    lab.shut_down().await;
}

/// F57 (QA round two, ssrf-01): under `security.resolve_on_host` a browser's
/// chain is judged by its addresses after the fact, with the http path's
/// own check: a public page's redirect, or its script, that took the tab to
/// a name of the operator's network is `ssrf_denied` at that hop, nothing
/// of the page kept, never tried again, even when the page came back.
#[tokio::test]
async fn with_resolve_on_host_a_browsers_chain_is_judged_by_its_addresses() {
    let mut lab = Box::pin(Lab::start_with(2, 149, FAST, |config| {
        config.security.resolve_on_host = true;
    }))
    .await;
    let hidden = format!("http://{HIDDEN}:8091/secret");
    let redirected = Lab::url("/go").to_string();
    let moved = Lab::url("/moves").to_string();
    let waiting = Lab::url("/waits").to_string();
    let through = Lab::url("/through").to_string();
    lab.chromium.with(|sidecar| {
        sidecar.pages.insert(
            redirected.clone(),
            json!({
                "final_url": hidden,
                "redirects": [{ "url": redirected, "status": 302, "location": hidden }],
                "dom_html": "<html><body>INTERNAL</body></html>",
            }),
        );
        sidecar.pages.insert(
            moved.clone(),
            json!({ "final_url": hidden, "dom_html": "<html><body>INTERNAL</body></html>" }),
        );
        // Sent there too, though nothing answered (the fourth review of #112).
        sidecar.pages.insert(
            waiting.clone(),
            json!({ "unanswered_url": hidden, "dom_html": "<html><body>Hello</body></html>" }),
        );
        // Sent there by a script and back: only the documents name it (F53).
        sidecar.pages.insert(
            through.clone(),
            json!({
                "documents": [through, hidden, through],
                "dom_html": "<html><body>Hello</body></html>",
            }),
        );
    });

    for path in ["/go", "/moves", "/waits", "/through"] {
        let report = lab.pipeline.fetch(get(path)).await.unwrap();

        assert_eq!(report.outcome, Outcome::SsrfDenied, "{path}");
        assert_eq!(report.reason.as_deref(), Some("ssrf_denied"));
        assert_eq!(report.attempts.len(), 1, "{path}: never tried again");
        let last = report.last.as_ref().unwrap();
        assert_eq!(last.final_url.as_deref(), Some(hidden.as_str()));
        assert_eq!(last.page.as_ref().unwrap().dom_html, None, "{path}");
        let evidence = &last.classification.evidence;
        assert!(
            evidence
                .iter()
                .any(|seen| seen.starts_with(&format!("redirect:1:{hidden}"))
                    && seen.contains("10.0.0.9")),
            "{path}: {evidence:?}"
        );
    }
    // A public chain passes; its names were looked up once each.
    let report = lab.pipeline.fetch(get("/fine")).await.unwrap();
    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    let asked = lab.names.asked.lock().unwrap().clone();
    assert!(asked.iter().any(|name| name == SITE), "{asked:?}");
    assert!(asked.iter().any(|name| name == HIDDEN), "{asked:?}");
    lab.shut_down().await;
}

/// The review of #141: a page whose tab waits for an address too long for a
/// result has no `unanswered_url`, and words in its place among the
/// documents. It is refused, not booked to the site as a timeout.
#[tokio::test]
async fn a_page_that_waits_for_an_address_nobody_can_name_is_refused() {
    let mut lab = Box::pin(Lab::start_with(2, 149, FAST, |_| ())).await;
    let start = Lab::url("/long").to_string();
    lab.chromium.with(|sidecar| {
        sidecar.pages.insert(
            start.clone(),
            json!({
                "error": { "code": "timeout", "message": "no answer", "net_error": null },
                "dom_html": null, "unanswered_url": null, "documents_truncated": true,
                "documents": [start, "an address of more than 8192 characters"],
                "documents_unanswered": [1],
            }),
        );
    });
    let report = lab.pipeline.fetch(get("/long")).await.unwrap();
    assert_eq!(report.outcome, Outcome::SsrfDenied, "{:?}", report.reason);
    assert_eq!(report.attempts.len(), 1, "never tried again");
    lab.shut_down().await;
}

/// F53: a name with no address is the guard's refusal where the site was
/// read, and a site that does not answer where nothing was: a page is not
/// refused for a link of it that went nowhere. An address of the operator's
/// network is refused whether or not it answered.
#[tokio::test]
async fn with_resolve_on_host_a_silent_address_is_refused_for_its_address_alone() {
    let mut lab = Box::pin(Lab::start_with(2, 149, FAST, |config| {
        config.security.resolve_on_host = true;
    }))
    .await;
    let hidden = format!("http://{HIDDEN}:8091/secret");
    let nowhere = "http://nowhere.example/gone";
    let mut roads = Vec::new();
    for (to, silent) in [(nowhere, true), (nowhere, false), (hidden.as_str(), true)] {
        for (how, over) in [
            ("off", json!({ "documents": ["", to, ""] })),
            (
                "waits",
                json!({ "documents": ["", to, ""], "unanswered_url": to }),
            ),
        ] {
            let path = format!("/{how}-{}", roads.len());
            let url = Lab::url(&path).to_string();
            let mut over = over;
            over["documents"][0] = json!(url);
            over["documents"][2] = json!(url);
            over["documents_unanswered"] = if silent { json!([1]) } else { json!([]) };
            over["dom_html"] = json!("<html><body>Hello</body></html>");
            lab.chromium.with(|sidecar| {
                sidecar.pages.insert(url, over);
            });
            roads.push((path, to == nowhere && silent));
        }
    }
    for (path, read) in roads {
        let report = lab.pipeline.fetch(get(&path)).await.unwrap();
        let expected = if read {
            Outcome::Ok
        } else {
            Outcome::SsrfDenied
        };
        assert_eq!(report.outcome, expected, "{path}: {:?}", report.reason);
    }
    // One name at five addresses, none of which answered, is looked up once;
    // where the last of them answered, that is its refusal.
    for answered in [false, true] {
        let path = format!("/many-{answered}");
        let url = Lab::url(&path).to_string();
        let mut documents = vec![url.clone()];
        documents.extend((0..5).map(|at| format!("http://nowhere.example/{at}")));
        let silent = if answered { 1..5 } else { 1..6 };
        let over = json!({
            "documents": documents, "documents_unanswered": silent.collect::<Vec<_>>(),
            "dom_html": "<html><body>Hello</body></html>",
        });
        lab.chromium.with(|sidecar| sidecar.pages.insert(url, over));
        lab.names.asked.lock().unwrap().clear();
        let report = lab.pipeline.fetch(get(&path)).await.unwrap();
        let expected = if answered {
            Outcome::SsrfDenied
        } else {
            Outcome::Ok
        };
        assert_eq!(report.outcome, expected, "{path}: {:?}", report.reason);
        let asked = lab.names.asked.lock().unwrap().clone();
        let of_it = asked.iter().filter(|name| *name == "nowhere.example");
        assert_eq!(of_it.count(), 1, "{asked:?}");
    }
    lab.shut_down().await;
}

/// Without the setting the proxy resolves: a browser's chain is judged by
/// its URL alone, and nothing is looked up on the host.
#[tokio::test]
async fn without_resolve_on_host_nothing_of_a_browsers_chain_is_looked_up() {
    let mut lab = Lab::start(2, 149, FAST).await;
    let redirected = Lab::url("/go").to_string();
    let elsewhere = "http://elsewhere.kage.test/page";
    lab.chromium.with(|sidecar| {
        sidecar.pages.insert(
            redirected.clone(),
            json!({
                "final_url": elsewhere,
                "redirects": [{ "url": redirected, "status": 302, "location": elsewhere }],
            }),
        );
    });
    let report = lab.pipeline.fetch(get("/go")).await.unwrap();
    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    assert_eq!(*lab.names.asked.lock().unwrap(), Vec::<String>::new());
    lab.shut_down().await;
}

/// F167 (QA round two, ssrf-06): a server's redirect may only send a browser
/// to `http` or `https`. A redirect to `file:`, `data:`, `ftp:` or
/// `javascript:`, which the sidecar reports as a hop the browser did not
/// get beyond, is `ssrf_denied` at the first attempt, nothing kept.
#[tokio::test]
async fn a_browsers_redirect_to_a_scheme_is_ssrf_denied_at_once() {
    let mut lab = Lab::start(2, 149, FAST).await;
    let targets = [
        "file:///etc/passwd",
        "data:text/html,<b>x</b>",
        "ftp://shop.kage.test/x",
        "javascript:alert(1)",
    ];
    for (n, target) in targets.iter().enumerate() {
        let url = Lab::url(&format!("/scheme-{n}")).to_string();
        lab.chromium.with(|sidecar| {
            sidecar.pages.insert(
                url.clone(),
                json!({
                    "final_url": url,
                    "status": null,
                    "redirects": [{ "url": url, "status": 302, "location": target }],
                    "dom_html": "<html><body>the browser's own error page</body></html>",
                    "error": {
                        "code": "navigation_failed",
                        "message": "net::ERR_UNSAFE_REDIRECT",
                        "net_error": "ERR_UNSAFE_REDIRECT",
                    },
                }),
            );
        });
        let report = lab
            .pipeline
            .fetch(get(&format!("/scheme-{n}")))
            .await
            .unwrap();
        assert_eq!(report.outcome, Outcome::SsrfDenied, "{target}");
        assert_eq!(report.attempts.len(), 1, "{target}");
        let last = report.last.as_ref().unwrap();
        assert_eq!(last.final_url.as_deref(), Some(*target));
        assert_eq!(last.page.as_ref().unwrap().dom_html, None, "{target}");
    }
    lab.shut_down().await;
}

/// F242 (QA round four, guard-02): a redirect whose `Location` names no
/// URL a browser can follow is one outcome at every level and in both
/// engines: `ssrf_denied` at the first attempt, nothing kept, nothing
/// against the site. The http path refuses the hop as no valid URL;
/// Firefox names the redirect and where it pointed, which the chain check
/// refuses the same way; Chrome refuses the redirect by itself and says so
/// only by its error (`net::ERR_INVALID_REDIRECT`), which was a failed
/// navigation, counted toward the site's server-error pause.
#[tokio::test]
#[allow(clippy::too_many_lines)] // Two levels and two engines' reports of one redirect.
async fn a_redirect_whose_location_does_not_parse_is_ssrf_denied_at_every_level() {
    let mut lab = Lab::start(2, 149, FAST).await;
    let targets = [
        "http://qa.kage.test:99999/x",
        "http://[zz]/x",
        "http://:8091/x",
        "http://%zz/x",
    ];
    for (n, target) in targets.iter().enumerate() {
        let redirect = format!("/unparsed-{n}");
        serve(
            &lab,
            &redirect,
            ResponseTemplate::new(302).insert_header("location", *target),
        )
        .await;
        // Level 0 and the persona's http path follow the redirect
        // themselves and refuse the hop.
        for level in [Level::Plain, Level::Emulated] {
            let report = lab.pipeline.fetch(at(level, &redirect)).await.unwrap();
            assert_eq!(report.outcome, Outcome::SsrfDenied, "{level:?} {target}");
            assert_eq!(report.reason.as_deref(), Some("ssrf_denied"));
            assert_eq!(report.attempts.len(), 1, "{level:?} {target}");
        }

        // The browsers report what they saw of it.
        let (firefox_path, chrome_path) = (
            format!("/unparsed-firefox-{n}"),
            format!("/unparsed-chrome-{n}"),
        );
        let firefox = Lab::url(&firefox_path).to_string();
        let chrome = Lab::url(&chrome_path).to_string();
        lab.chromium.with(|sidecar| {
            sidecar.pages.insert(
                firefox.clone(),
                json!({
                    "final_url": target,
                    "status": null,
                    "redirects": [{ "url": firefox, "status": 302, "location": target }],
                    "dom_html": null,
                    "error": {
                        "code": "navigation_failed",
                        "message": "page.goto: NS_ERROR_CORRUPTED_CONTENT",
                        "net_error": "NS_ERROR_CORRUPTED_CONTENT",
                    },
                }),
            );
            sidecar.pages.insert(
                chrome.clone(),
                json!({
                    "final_url": chrome,
                    "status": null,
                    "redirects": [],
                    "dom_html": null,
                    "error": {
                        "code": "navigation_failed",
                        "message": format!("page.goto: net::ERR_INVALID_REDIRECT at {chrome}"),
                        "net_error": "ERR_INVALID_REDIRECT",
                    },
                }),
            );
        });
        for (seen, final_url) in [(&firefox_path, *target), (&chrome_path, chrome.as_str())] {
            let report = lab.pipeline.fetch(get(seen)).await.unwrap();
            assert_eq!(report.outcome, Outcome::SsrfDenied, "{seen}");
            assert_eq!(report.reason.as_deref(), Some("ssrf_denied"), "{seen}");
            assert_eq!(report.attempts.len(), 1, "{seen}: never tried again");
            let last = report.last.as_ref().unwrap();
            assert_eq!(last.final_url.as_deref(), Some(final_url), "{seen}");
            assert!(
                last.classification
                    .evidence
                    .iter()
                    .any(|evidence| evidence.starts_with("redirect:1:")),
                "{seen}: {:?}",
                last.classification.evidence
            );
        }
    }
    // Nothing is booked against the site: no pause after server errors
    // (four failed navigations in a row would have paused it), no cooldown.
    assert_eq!(lab.scheduler.server_error_pause(SITE, lab.now()), None);
    let facts = lab.backend.facts(SITE).await.unwrap();
    assert!(
        facts
            .states
            .values()
            .all(|state| state.cooldown_until.is_none()),
        "{:?}",
        facts.states
    );
    lab.shut_down().await;
}

#[tokio::test]
async fn without_an_http_path_level_one_is_refused_and_the_browser_is_not() {
    // Chromium 155: no profile exists for it, as in this release.
    let mut lab = Lab::start(2, 155, FAST).await;
    serve(&lab, "/page", page("The shop")).await;

    let report = lab.pipeline.fetch(get("/page")).await.unwrap();

    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    assert_eq!(report.attempts.len(), 1);
    assert_eq!(report.attempts[0].render, Render::Browser);
    // No handoff: there is no jar to hand to.
    let last = report.last.as_ref().unwrap();
    assert_eq!(
        (last.cookies_to_browser, last.cookies_to_http),
        (None, None)
    );
    assert_eq!(lab.chromium.with(|sidecar| sidecar.exported.len()), 0);
    assert_eq!(lab.received("/page").await.len(), 0);

    // Every persona is browser-only: level 1 is unavailable, not waiting
    // for a persona (ADR 0017).
    let refused = lab.pipeline.fetch(http("/page")).await.unwrap();
    assert_eq!(refused.outcome, Outcome::ProviderError);
    assert_eq!(refused.reason.as_deref(), Some("level_unavailable"));
    assert_eq!(refused.retry_at, None);
    assert_eq!(refused.attempts, []);
    lab.shut_down().await;
}

/// ADR 0024: a persona an older image made is moved before level 1 sends
/// for it, and where it cannot be, the site is asked nothing.
#[tokio::test]
async fn level_one_sends_the_browser_the_engine_runs_or_nothing() {
    let mut lab = Lab::start_with(1, 149, FAST, |config| {
        config.personas.mix = vec![kage_core::persona::mix::MixEntry {
            engine: Engine::Firefox,
            os: ClaimedOs::Windows,
            weight: 1,
        }];
    })
    .await;
    serve(
        &lab,
        "/page",
        page("The shop").insert_header("set-cookie", "sid=abc; Path=/"),
    )
    .await;
    serve(&lab, "/next", page("The next page")).await;
    let id = lab.personas[0].id;
    let made_by = async |lab: &Lab, major: u32| {
        lab.store()
            .personas()
            .modify(id, |stored| {
                stored.browser_major = major;
                stored.user_agent = user_agent(Engine::Firefox, u64::from(major));
                stored.wreq_profile = None;
            })
            .await
            .unwrap()
            .unwrap();
    };
    let asked = async |lab: &Lab, path: &str| -> Vec<_> {
        let received = lab.received(path).await;
        received
            .iter()
            .map(|request| (header(request, "user-agent"), header(request, "cookie")))
            .collect()
    };
    let now = Some(user_agent(Engine::Firefox, 156));

    made_by(&lab, 152).await;
    let report = lab.pipeline.fetch(http("/page")).await.unwrap();
    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    assert_eq!(report.attempts.len(), 1);
    assert_eq!(asked(&lab, "/page").await, [(now.clone(), None)]);
    let sidecar = |lab: &Lab| {
        lab.firefox
            .with(|sidecar| (sidecar.upgraded.len(), sidecar.opened.len()))
    };
    assert_eq!(sidecar(&lab), (1, 0));

    // Its cookies go with it.
    made_by(&lab, 152).await;
    let report = lab.pipeline.fetch(http("/next")).await.unwrap();
    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    let next = [(now, Some("sid=abc".to_owned()))];
    assert_eq!(asked(&lab, "/next").await, next);
    assert_eq!(sidecar(&lab), (2, 0));

    // The image is not the one the configuration names.
    made_by(&lab, 152).await;
    lab.firefox.with(|sidecar| sidecar.major = 155);
    let report = lab.pipeline.fetch(http("/next")).await.unwrap();
    assert_eq!(report.outcome, Outcome::ProviderError);
    assert_eq!(asked(&lab, "/next").await, next);
    let stored = lab.store().personas().get(id).await.unwrap().unwrap();
    assert_eq!(stored.browser_major, 152);
    lab.shut_down().await;
}

#[tokio::test]
async fn a_plain_client_names_itself_and_leaves_through_the_sites_scouts_proxy() {
    let mut lab = Lab::start(2, 149, FAST).await;
    serve(
        &lab,
        "/plain",
        page("The shop").insert_header("set-cookie", "sid=abc; Path=/"),
    )
    .await;

    let report = lab
        .pipeline
        .fetch(at(Level::Plain, "/plain"))
        .await
        .unwrap();

    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    assert_eq!(report.persona, None);
    let [attempt] = report.attempts.as_slice() else {
        panic!("one attempt, not {:?}", report.attempts);
    };
    assert_eq!(
        (attempt.persona_id, attempt.engine, attempt.exit),
        (None, None, Some(Exit::Pool))
    );
    assert_eq!(attempt.render, Render::Http);
    assert_eq!(attempt.seed, None);
    let fetched = report.last.as_ref().unwrap().fetched.as_ref().unwrap();
    assert!(fetched.text().contains("<h1>The shop</h1>"));

    // The site saw a client that names itself, and nothing of a person.
    let received = lab.received("/plain").await;
    assert_eq!(received.len(), 1);
    assert_eq!(
        header(&received[0], "user-agent"),
        Some(DEFAULT_PLAIN_USER_AGENT.to_owned())
    );
    assert_eq!(header(&received[0], "accept"), Some("*/*".to_owned()));
    assert_eq!(header(&received[0], "accept-language"), None);
    assert_eq!(header(&received[0], "referer"), None);

    // It left through the proxy of the site's scout, with the provider's
    // credentials added by the forwarder; the other proxy saw nothing.
    let site = kage_crawl::site::of_host(SITE);
    let scout = lab.backend.scout(&site).await.unwrap().unwrap();
    let scout = persona_of(&lab, scout);
    let own = lab.proxy_of(&scout);
    let plain = own.plain();
    assert_eq!(plain.len(), 1);
    assert_eq!(plain[0].target, format!("http://{SITE}/plain"));
    assert_eq!(
        plain[0].header("proxy-authorization"),
        Some(basic(PROXY_USER, PROXY_PASS))
    );
    for other in lab.proxies.iter().filter(|proxy| proxy.addr != own.addr) {
        assert_eq!(other.seen().len(), 0);
    }
    assert!(lab.pool.last_traffic(scout.proxy_id).is_some());

    // Its bytes are nobody's: counted toward the site, through the pool.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let counted = lab.forwarder.meter().drain();
    assert_eq!(counted.len(), 1, "{counted:?}");
    assert_eq!((counted[0].persona, counted[0].egress), (None, Exit::Pool));
    assert_eq!(counted[0].domain, SITE);
    assert_eq!((counted[0].bytes_up, counted[0].bytes_down), own.bytes());

    // It keeps nothing: the next one sends no cookie, from the same exit.
    let again = lab
        .pipeline
        .fetch(at(Level::Plain, "/plain"))
        .await
        .unwrap();
    assert_eq!(again.outcome, Outcome::Ok, "{:?}", again.reason);
    let received = lab.received("/plain").await;
    assert_eq!(received.len(), 2);
    assert_eq!(header(&received[1], "cookie"), None);
    assert_eq!(own.plain().len(), 2);

    // Nobody's calendar counted a page; the store has them with their
    // exit and their level.
    let facts = lab.backend.facts(SITE).await.unwrap();
    assert!(facts.states.is_empty(), "{:?}", facts.states);
    let store = lab.store();
    let attempts = store
        .attempts()
        .list_for_request(report.request)
        .await
        .unwrap();
    assert_eq!(attempts[0].exit, Some(Exit::Pool));
    assert_eq!(attempts[0].persona_id, None);
    let request = store.requests().get(report.request).await.unwrap().unwrap();
    assert_eq!(request.level, Level::Plain);
    lab.shut_down().await;
}

/// F88: a page the http path cut inside its head has no text in the part
/// that is left, and is no blank page for it, at level 0 and level 1; the
/// same first bytes as the whole answer are one.
#[tokio::test]
async fn a_page_cut_in_its_head_is_not_judged_blank() {
    let mut lab = Lab::start(2, 149, FAST).await;
    let styles = format!(
        "<style>{}</style><title>",
        ".grid-item{display:block}".repeat(200)
    );
    let long = article("The shop").replacen("<title>", &styles, 1);
    assert!(long.find("</style>").unwrap() > 1_000);
    let html =
        |body: &str| ResponseTemplate::new(200).set_body_raw(body, "text/html; charset=utf-8");
    serve(&lab, "/long", html(&long)).await;
    serve(&lab, "/blank", html(&long[..1_000])).await;

    for level in [Level::Plain, Level::Emulated] {
        let cut_at = |path: &str| FetchOrder {
            max_body_bytes: Some(1_000),
            max_retries: Some(0),
            ..at(level, path)
        };
        let report = lab.pipeline.fetch(cut_at("/long")).await.unwrap();
        assert_eq!(report.outcome, Outcome::Ok, "{level:?}");
        let last = report.last.as_ref().unwrap();
        assert!(last.body_cut());
        assert_eq!(last.fetched.as_ref().unwrap().text().len(), 1_000);

        let report = lab.pipeline.fetch(cut_at("/blank")).await.unwrap();
        assert_eq!(report.outcome, Outcome::SoftBlock, "{level:?}");
        assert!(!report.last.as_ref().unwrap().body_cut());
    }
    lab.shut_down().await;
}

/// F88, second step: a browser's document is judged by all of it the
/// operator lets in, whatever the caller keeps, and the caller has their
/// own cut of it. A captcha wall cut before its widget, or behind it, is the
/// wall; a page with little text at its start and much of it later is a
/// page. Where the body as it was sent is captured too, the sidecar cuts as
/// the caller asks, and the verdict is the first part's.
#[tokio::test]
async fn a_callers_small_limit_does_not_hide_a_wall_from_the_verdict() {
    let mut lab = Lab::start(3, 163, FAST).await;
    let wall = "<html><head><title>Are you a robot?</title></head><body>\
        <h1>Please confirm you are not a robot</h1><div class=\"g-recaptcha\" data-sitekey=\"k\">\
        </div><p>We have noticed unusual activity from your network.</p></body></html>";
    let html = json!([{ "name": "content-type", "value": "text/html; charset=utf-8" }]);
    let served = |document: &str| json!({ "headers": html, "dom_html": document });
    let small = |path: &str, bytes: u64| FetchOrder {
        max_body_bytes: Some(bytes),
        max_retries: Some(0),
        ..get(path)
    };
    let good = article("The shop").replacen(
        "<body>",
        "<body><div class=\"g-recaptcha\" data-size=\"invisible\"></div>",
        1,
    );
    let to = good.find("invisible").unwrap() + 12;
    lab.chromium.with(|sidecar| {
        for document in [&good, wall, wall] {
            sidecar.next_pages.push_back(served(document));
        }
    });

    let page = lab
        .pipeline
        .fetch(small("/shop", u64::try_from(to).unwrap()))
        .await
        .unwrap();
    assert_eq!(page.outcome, Outcome::Ok, "{:?}", page.reason);
    let last = page.last.as_ref().unwrap();
    assert!(last.body_cut());
    assert_eq!(
        last.page.as_ref().unwrap().dom_html.as_deref(),
        Some(&good[..to])
    );
    for bytes in [60, 180] {
        let report = lab.pipeline.fetch(small("/wall", bytes)).await.unwrap();
        assert_eq!(report.outcome, Outcome::Captcha, "{bytes}: {report:?}");
        let page = report.last.as_ref().unwrap().page.as_ref().unwrap();
        let kept = usize::try_from(bytes).unwrap();
        assert_eq!(page.dom_html.as_deref(), Some(&wall[..kept]));
        assert!(page.dom_truncated);
    }

    lab.chromium.with(|sidecar| {
        let mut cut = served(&wall[..60]);
        cut["dom_truncated"] = json!(true);
        sidecar.next_pages.push_back(cut);
    });
    let mut raw = small("/raw", 60);
    raw.capture.raw = true;
    let report = lab.pipeline.fetch(raw).await.unwrap();
    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    let asked = lab.chromium.with(|sidecar| {
        let asked = |page: &Value| page["max_body_bytes"].clone();
        sidecar.navigated.iter().map(asked).collect::<Vec<_>>()
    });
    assert_eq!(asked, [10_000_000, 10_000_000, 10_000_000, 60]);
    lab.shut_down().await;
}

/// F225 beside F88: nothing judges the bytes of a file a browser saved, so
/// the sidecar is told the caller's limit for it, apart from the operator's
/// for the document: the browser gives the file up there, and the caller has
/// what they asked for.
#[tokio::test]
async fn a_file_is_cut_at_the_callers_limit_though_a_document_is_judged_whole() {
    let mut lab = Lab::start(3, 163, FAST).await;
    lab.chromium.with(|sidecar| {
        for _ in 0..3 {
            sidecar.next_pages.push_back(json!({
                "headers": [{ "name": "content-type", "value": "text/csv" }],
                "title": null,
                "error": { "code": "aborted", "message": "the answer is a file", "net_error": null },
                "dom_html": null,
                "raw_body": {
                    "data": "a".repeat(500), "encoding": "utf8", "bytes": 500, "truncated": false,
                },
                "download": { "file_name": "long.csv" },
                "missing": [],
            }));
        }
    });
    let order = |most: Option<u64>, raw: bool| {
        let mut order = FetchOrder {
            max_body_bytes: most,
            max_retries: Some(0),
            ..get("/long.csv")
        };
        order.capture.raw = raw;
        order
    };
    for (most, raw, kept) in [
        (Some(100), false, 100),
        (Some(100), true, 100),
        (None, false, 500),
    ] {
        let report = lab.pipeline.fetch(order(most, raw)).await.unwrap();
        assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
        assert_eq!(report.reason.as_deref(), Some("download"));
        let last = report.last.as_ref().unwrap();
        let body = last.page.as_ref().unwrap().raw_body.as_ref().unwrap();
        assert_eq!(body.data.len(), kept, "{most:?} {raw}");
        assert_eq!(last.body_cut(), kept < 500, "{most:?} {raw}");
    }
    let asked = lab.chromium.with(|sidecar| {
        let asked = |page: &Value| {
            (
                page["max_body_bytes"].as_u64(),
                page["max_file_bytes"].as_u64(),
            )
        };
        sidecar.navigated.iter().map(asked).collect::<Vec<_>>()
    });
    // It is named only where it differs.
    assert_eq!(
        asked,
        [
            (Some(10_000_000), Some(100)),
            (Some(100), None),
            (Some(10_000_000), None),
        ]
    );
    lab.shut_down().await;
}

/// F166 (QA round two, http-02): a site's level 0 traffic leaves through
/// that site's one plain exit. A plain client's redirect to another site is
/// asked for from the other site's own exit (its scout's proxy here), never
/// from the first site's, which may read the other one as a person; the
/// way back leaves from the first site's again.
#[tokio::test]
async fn a_plain_clients_hop_to_another_site_leaves_from_that_sites_own_exit() {
    const OTHER: &str = "shop.other.test";
    let mut lab = Lab::start(2, 149, FAST).await;
    let other = wiremock::MockServer::start().await;
    for proxy in &lab.proxies {
        proxy.route(&format!("{OTHER}:80"), *other.address());
    }
    Mock::given(path("/land"))
        .respond_with(
            ResponseTemplate::new(302).insert_header("location", format!("http://{SITE}/home")),
        )
        .mount(&other)
        .await;
    serve(
        &lab,
        "/leave",
        ResponseTemplate::new(302).insert_header("location", format!("http://{OTHER}/land")),
    )
    .await;
    serve(&lab, "/home", page("The shop")).await;
    // Each site has a scout of its own, and so an exit of its own.
    let (first, second) = (lab.personas[0].clone(), lab.personas[1].clone());
    let now = jiff::Timestamp::now();
    let own_site = kage_crawl::site::of_host(SITE);
    lab.backend
        .set_scout(&own_site, first.id, now)
        .await
        .unwrap();
    lab.backend
        .set_scout(&kage_crawl::site::of_host(OTHER), second.id, now)
        .await
        .unwrap();

    let report = lab
        .pipeline
        .fetch(at(Level::Plain, "/leave"))
        .await
        .unwrap();

    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    let last = report.last.as_ref().unwrap();
    assert_eq!(
        last.final_url.as_deref(),
        Some(format!("http://{SITE}/home").as_str())
    );
    let targets = |persona: &Persona| -> Vec<String> {
        lab.proxy_of(persona)
            .plain()
            .into_iter()
            .map(|seen| seen.target)
            .collect()
    };
    assert_eq!(
        targets(&first),
        [
            format!("http://{SITE}/leave"),
            format!("http://{SITE}/home")
        ]
    );
    assert_eq!(targets(&second), [format!("http://{OTHER}/land")]);
    // The other site saw Kage's client from its own exit only.
    let received = other.received_requests().await.unwrap();
    assert_eq!(received.len(), 1);
    assert_eq!(
        header(&received[0], "user-agent"),
        Some(DEFAULT_PLAIN_USER_AGENT.to_owned())
    );
    lab.shut_down().await;
}

/// F644: where the exit of a hop to another site fails, the pool is told of
/// that exit, not of the one the first site had already answered through.
#[tokio::test]
async fn a_hops_failed_exit_is_told_to_the_pool_and_not_the_first_hops() {
    const OTHER: &str = "shop.other.test";
    let mut lab = Lab::start(2, 149, FAST).await;
    serve(
        &lab,
        "/leave",
        ResponseTemplate::new(302).insert_header("location", format!("http://{OTHER}/land")),
    )
    .await;
    let (first, second) = (lab.personas[0].clone(), lab.personas[1].clone());
    let now = jiff::Timestamp::now();
    for (site, scout) in [(SITE, &first), (OTHER, &second)] {
        lab.backend
            .set_scout(&kage_crawl::site::of_host(site), scout.id, now)
            .await
            .unwrap();
    }
    // The other site's exit no longer takes the provider's login.
    lab.proxy_of(&second).refuse_login(true);

    let order = FetchOrder {
        max_retries: Some(0),
        ..at(Level::Plain, "/leave")
    };
    let report = lab.pipeline.fetch(order).await.unwrap();

    assert_eq!(report.outcome, Outcome::ProviderError);
    assert_eq!(report.reason.as_deref(), Some("proxy_failed"));
    assert_eq!(lab.proxy_of(&first).plain().len(), 1);
    assert_eq!(lab.proxy_of(&second).refused(), 1);
    let told = |persona: &Persona| lab.pool.last_traffic_failure(persona.proxy_id).is_some();
    assert!(told(&second), "the exit that failed is probed");
    assert!(!told(&first), "the exit that answered is not");
    lab.shut_down().await;
}

/// F74: a client of level 1 does not follow a redirect to a site that knows
/// its persona's address as a plain exit: nothing is asked of it, and a
/// session, which never moves, ends there.
#[tokio::test]
async fn a_persona_is_not_led_to_a_site_that_had_its_address_as_a_plain_exit() {
    const OTHER: &str = "shop.other.test";
    let mut lab = Lab::start(1, 149, FAST).await;
    let other = wiremock::MockServer::start().await;
    lab.proxies[0].route(&format!("{OTHER}:80"), *other.address());
    Mock::given(path("/land"))
        .respond_with(page("Landed"))
        .mount(&other)
        .await;
    serve(
        &lab,
        "/leave",
        ResponseTemplate::new(302).insert_header("location", format!("http://{OTHER}/land")),
    )
    .await;
    let persona = lab.personas[0].clone();
    let order = || FetchOrder {
        pin: Some(persona.id),
        ..at(Level::Emulated, "/leave")
    };
    // It is, before the site ever had the address as its exit.
    let led = lab.pipeline.fetch(order()).await.unwrap();
    assert_eq!(led.outcome, Outcome::Ok, "{:?}", led.reason);
    assert_eq!(other.received_requests().await.unwrap().len(), 1);

    sqlx::query("INSERT INTO plain_exit_sites VALUES ($1, $2, '', now())")
        .bind(kage_crawl::site::of_host(OTHER))
        .bind(persona.proxy_id.as_uuid())
        .execute(lab.store().pool())
        .await
        .unwrap();
    let stopped = lab.pipeline.fetch(order()).await.unwrap();
    assert_eq!(stopped.outcome, Outcome::ProviderError);
    assert_eq!(
        stopped.reason.as_deref(),
        Some(kage_scheduler::SESSION_PERSONA_CONFLICT)
    );
    assert_eq!(other.received_requests().await.unwrap().len(), 1);
    lab.shut_down().await;
}

/// F74, on the real store and pool: a vendor moves the site's plain exit
/// onto the address a persona read the site from. The address is looked at
/// before the exit is used, and nothing leaves by it.
#[tokio::test]
async fn an_exit_moved_onto_a_readers_address_sends_nothing_more() {
    let mut lab = Lab::start(0, 149, FAST).await;
    serve(&lab, "/plain", page("The shop")).await;
    // Older than the persona's proxy, so that it is the one that stays when
    // the two are found to share an address.
    let exit = TestProxy::start().await;
    exit.route(&format!("{SITE}:80"), *lab.site.address());
    let provider_ref = lab.provider.add("", &exit);
    lab.pool.reconcile().await.unwrap();
    let live = lab.pool.live().await.unwrap();
    let row = live
        .iter()
        .find(|proxy| proxy.provider_ref == provider_ref)
        .unwrap();
    lab.probe_ok(row.id, 77).await;
    let reader = lab.add_persona().await;
    let read = lab
        .pipeline
        .fetch(at(Level::Emulated, "/plain"))
        .await
        .unwrap();
    assert_eq!(read.outcome, Outcome::Ok, "{:?}", read.reason);
    let plain = async || {
        lab.pipeline
            .fetch(at(Level::Plain, "/plain"))
            .await
            .unwrap()
    };
    assert_eq!(plain().await.outcome, Outcome::Ok);
    assert_eq!(exit.plain().len(), 1);

    let there = lab.store().proxies().get(reader.proxy_id).await.unwrap();
    let address = there.unwrap().last_health.unwrap().exit_ip.unwrap();
    let IpAddr::V4(address) = address else {
        panic!("the lab's addresses are IPv4");
    };
    let moved = lab.probe_ok(row.id, address.octets()[2]).await;
    assert!(moved.state.is_usable() && !moved.exit_shared());
    let report = plain().await;
    assert_eq!(report.reason.as_deref(), Some("plain_exit_unavailable"));
    assert_eq!(exit.plain().len(), 1);
    lab.shut_down().await;
}

#[tokio::test]
async fn a_domain_that_blocks_is_paused_in_the_store() {
    let rules = "defaults: { pacing: fast, active_hours: ignore, \
                 breaker_threshold: 2, breaker_pause: 30m, retries: 1 }\ndomains: {}\n";
    let mut lab = Lab::start(3, 149, rules).await;
    lab.chromium.with(|sidecar| {
        sidecar.next_pages.push_back(waf_block());
        sidecar.next_pages.push_back(waf_block());
    });

    let report = lab.pipeline.fetch(get("/page")).await.unwrap();

    assert_eq!(report.outcome, Outcome::Forbidden);
    assert_eq!(report.attempts.len(), 2);
    let breaker = lab
        .store()
        .domain_breakers()
        .get(SITE)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(breaker.state, BreakerState::Open);
    assert_eq!(breaker.trips, 1);
    let pause = breaker.paused_until.unwrap() - report.attempts[1].finished_at;
    assert_eq!(pause.as_mins(), 30);
    assert!(lab.alerts.kinds().contains(&AlertKind::DomainPaused));

    // What a restart would read: the next request is answered at once.
    let refused = lab.pipeline.fetch(get("/other")).await.unwrap();
    assert_eq!(refused.outcome, Outcome::ProviderError);
    assert_eq!(refused.reason.as_deref(), Some("domain_paused"));
    assert_eq!(refused.retry_at, breaker.paused_until);
    assert_eq!(lab.chromium.with(|sidecar| sidecar.navigated.len()), 2);
    lab.shut_down().await;
}

/// F283: a turn that is given back leaves the persona's row in the store as
/// it was, and one of a persona that is gone is no error.
#[tokio::test]
async fn a_request_taken_back_in_the_store_was_never_made() {
    let mut lab = Lab::start(1, 149, FAST).await;
    let persona = lab.personas[0].id;
    // A clock reads nanoseconds, the store keeps microseconds.
    let first = lab.now() + jiff::SignedDuration::from_nanos(1);
    let second = first + jiff::SignedDuration::from_secs(5);
    let state = async || {
        let states = lab.store().persona_domain_state();
        states.get(persona, SITE).await.unwrap().unwrap()
    };

    let before = lab.backend.dispatched(persona, SITE, None, first).await;
    assert_eq!(before.unwrap().before, None);
    let read = state().await;
    let before = lab.backend.dispatched(persona, SITE, None, second).await;
    let before = before.unwrap().before;
    assert_eq!(before, read.last_request_at);
    lab.backend
        .undispatched(persona, SITE, second, before)
        .await
        .unwrap();
    assert_eq!(state().await, read);
    lab.backend
        .undispatched(persona, SITE, first, None)
        .await
        .unwrap();
    assert_eq!(state().await.last_request_at, None);
    let gone = PersonaId::new();
    let unknown = lab.backend.undispatched(gone, SITE, first, None).await;
    assert!(unknown.is_ok(), "{unknown:?}");
    lab.shut_down().await;
}

/// F451: the step that takes the trial of a paused site says who has it: the
/// first request is the trial, a later one is told when to ask again, also
/// once the site has turned the first away, and goes when it has answered.
#[tokio::test]
async fn the_store_makes_one_request_the_trial_of_a_paused_site() {
    let mut lab = Lab::start(2, 149, FAST).await;
    let [first, second] = [0, 1].map(|n| lab.personas[n].id);
    let rules = BreakerRules {
        threshold: 1,
        pause: Duration::from_mins(30),
        max_pause: Duration::from_hours(6),
        trial_timeout: Duration::from_mins(10),
    };
    lab.half_open(SITE).await;
    let began = lab.now();
    let (backend, store) = (&lab.backend, lab.store());
    let asks = async |persona, trial, at| {
        let counted = backend.dispatched(persona, SITE, trial, at).await;
        counted.unwrap().admission
    };
    let breaker = async || store.domain_breakers().get(SITE).await.unwrap().unwrap();

    assert_eq!(asks(second, None, began).await, None);
    assert_eq!(breaker().await.trial_started_at, None);
    let taken = asks(first, Some(rules), began).await;
    assert_eq!(taken, Some(Admission::Trial));
    let trial = breaker().await.trial_started_at;
    assert!(trial.is_some());

    let later = began + jiff::SignedDuration::from_secs(1);
    let until = trial.map(|trial| trial + jiff::SignedDuration::from_mins(10));
    let paused = asks(second, Some(rules), later).await;
    assert_eq!(paused, Some(Admission::Paused { until }));
    assert_eq!(breaker().await.trial_started_at, trial);

    backend.breaker_block(SITE, &rules, later).await.unwrap();
    let until = breaker().await.paused_until;
    assert!(until > Some(later));
    let paused = asks(second, Some(rules), later).await;
    assert_eq!(paused, Some(Admission::Paused { until }));

    let over = later + jiff::SignedDuration::from_hours(2);
    backend.breaker_success(SITE, over).await.unwrap();
    let goes = asks(second, Some(rules), over).await;
    assert_eq!(goes, Some(Admission::Flow));
    lab.shut_down().await;
}

/// F451, at the same moment: two servers ask for the trial while the row of
/// the site's breaker is locked, so neither has read what the other writes.
/// One of them is the trial once the lock is gone, and the other is told.
#[tokio::test]
async fn of_two_requests_that_wait_for_the_breaker_one_is_the_trial() {
    let mut lab = Lab::start(2, 149, FAST).await;
    let rules = BreakerRules {
        threshold: 1,
        pause: Duration::from_mins(30),
        max_pause: Duration::from_hours(6),
        trial_timeout: Duration::from_mins(10),
    };
    lab.half_open(SITE).await;
    let mut holder = PgConnection::connect(&lab.db.url).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "BEGIN; SELECT * FROM domain_breakers WHERE domain = '{SITE}' FOR UPDATE"
    )))
    .execute(&mut holder)
    .await
    .unwrap();

    let at = lab.now();
    let asked: Vec<_> = lab
        .personas
        .iter()
        .map(|persona| {
            let (backend, persona) = (Arc::clone(&lab.backend), persona.id);
            tokio::spawn(async move { backend.dispatched(persona, SITE, Some(rules), at).await })
        })
        .collect();
    let mut waiting = 0_i64;
    for _ in 0..1000 {
        // Within a transaction the sessions are looked at once otherwise.
        sqlx::raw_sql("SELECT pg_stat_clear_snapshot()")
            .execute(&mut holder)
            .await
            .unwrap();
        waiting = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity
             WHERE wait_event_type = 'Lock' AND query LIKE '%domain_breakers%'",
        )
        .fetch_one(&mut holder)
        .await
        .unwrap();
        if waiting == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    sqlx::raw_sql("ROLLBACK")
        .execute(&mut holder)
        .await
        .unwrap();
    assert_eq!(waiting, 2, "both wait for the breaker's row");

    let mut said = Vec::new();
    for asked in asked {
        said.push(asked.await.unwrap().unwrap().admission.unwrap());
    }
    let breaker = lab.store().domain_breakers().get(SITE).await.unwrap();
    let until = breaker.unwrap().trial_started_at.unwrap() + jiff::SignedDuration::from_mins(10);
    let paused = Admission::Paused { until: Some(until) };
    assert_eq!(said.iter().filter(|said| **said == paused).count(), 1);
    assert!(said.contains(&Admission::Trial), "{said:?}");
    lab.shut_down().await;
}

/// F460: a request whose trial the store could not be asked for does not
/// leave, and is no page of the persona's day on the site either.
#[tokio::test]
async fn a_request_whose_trial_could_not_be_asked_for_is_no_page() {
    let mut lab = Lab::start(1, 149, FAST).await;
    lab.half_open(SITE).await;
    let pool = lab.store().pool().clone();
    sqlx::raw_sql(
        "CREATE FUNCTION not_now() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN RAISE EXCEPTION 'not now'; END $$;
         CREATE TRIGGER not_now BEFORE UPDATE ON domain_breakers
             FOR EACH ROW EXECUTE FUNCTION not_now();",
    )
    .execute(&pool)
    .await
    .unwrap();
    let refused = lab.pipeline.fetch(http("/start")).await.unwrap();
    assert_eq!(refused.reason.as_deref(), Some("no_persona"));
    let facts = lab.backend.facts(SITE).await.unwrap();
    assert_eq!(facts.states, std::collections::HashMap::default());
    assert_eq!(facts.breaker.unwrap().trial_started_at, None);

    sqlx::raw_sql("DROP TRIGGER not_now ON domain_breakers")
        .execute(&pool)
        .await
        .unwrap();
    serve(&lab, "/start", page("The shop")).await;
    let report = lab.pipeline.fetch(http("/start")).await.unwrap();
    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    let facts = lab.backend.facts(SITE).await.unwrap();
    let persona = lab.personas[0].id;
    assert_eq!(facts.states[&persona].requests_today, 1);
    lab.shut_down().await;
}

/// F386, F396: two workers that count the page one attempt read count it once,
/// also when one of them comes after a later page of the site; a page of
/// another attempt is another one.
#[tokio::test]
async fn a_page_an_attempt_was_led_to_is_counted_once_in_the_store() {
    let mut lab = Lab::start(1, 149, FAST).await;
    let persona = lab.personas[0].id;
    let read = lab.now();
    let later = read + jiff::SignedDuration::from_secs(3);
    let counted = async || {
        let states = lab.store().persona_domain_state();
        let state = states.get(persona, SITE).await.unwrap().unwrap();
        (
            state.requests_today,
            state.last_request_at.unwrap().as_millisecond(),
        )
    };
    let (first, second) = (AttemptId::new(), AttemptId::new());
    let count = |attempt, at| lab.backend.led(persona, SITE, (attempt, at));
    let (one, other) = tokio::join!(count(first, read), count(first, read));
    one.unwrap();
    other.unwrap();
    assert_eq!(counted().await, (1, read.as_millisecond()));
    count(second, later).await.unwrap();
    assert_eq!(counted().await, (2, later.as_millisecond()));
    // The worker that lost the job counts after the one that took it over.
    count(first, read).await.unwrap();
    assert_eq!(counted().await, (2, later.as_millisecond()));
    lab.shut_down().await;
}

#[tokio::test]
async fn nothing_is_fetched_while_a_leak_is_on_record() {
    let mut lab = Lab::start(2, 149, FAST).await;
    serve(&lab, "/page", page("The shop")).await;
    let leaking = lab.personas[0].proxy_id;
    let at = lab.now();
    // A probe through the proxy showed the host's own address.
    let report = ProbeReport {
        at,
        exit: Ok(ExitObservation {
            ip: "192.0.2.77".parse().unwrap(),
            latency_ms: 3,
            connect_ms: None,
            tls_ms: None,
        }),
        leak: Some(true),
        geo: None,
    };
    lab.pool.record_probe(leaking, &report).await.unwrap();
    assert!(lab.pool.egress_unsafe().await.unwrap());

    let refused = lab.pipeline.fetch(http("/page")).await.unwrap();

    assert_eq!(refused.outcome, Outcome::ProviderError);
    assert_eq!(refused.reason.as_deref(), Some("egress_unsafe"));
    assert_eq!(refused.attempts, []);
    assert_eq!(lab.received("/page").await.len(), 0);

    // The operator looked into it and cleared the flag.
    lab.pool.clear_egress_unsafe().await.unwrap();
    let served = lab.pipeline.fetch(http("/page")).await.unwrap();
    assert_eq!(served.outcome, Outcome::Ok, "{:?}", served.reason);
    lab.shut_down().await;
}

/// F659: work sent before a persona that may take it was made waits for it:
/// a job's page is asked again a minute on, a fetch is told that moment. What
/// no persona made here could take still ends at once.
#[tokio::test]
async fn work_waits_for_a_persona_that_is_still_to_be_made() {
    let mut lab = Lab::start(0, 149, FAST).await;
    serve(&lab, "/page", page("The shop")).await;
    let (_keep, stop) = tokio::sync::watch::channel(false);
    let job = |engine| FetchOrder {
        engines: vec![engine],
        ..FetchOrder::get(Lab::url("/page"), Priority::Job)
    };

    // A pool of nobody has nobody to wait for.
    let refused = lab.pipeline.fetch(http("/page")).await.unwrap();
    assert_eq!(refused.reason.as_deref(), Some("no_persona"));
    assert_eq!(refused.retry_at, None);

    let proxy = lab.add_proxy().await;
    let before = lab.now();
    let refused = lab.pipeline.fetch(http("/page")).await.unwrap();
    assert_eq!(refused.reason.as_deref(), Some("no_persona"));
    let told = refused.retry_at.expect("a moment to ask again");
    let minute = jiff::SignedDuration::from_mins(1);
    assert!(told >= before + minute && told <= lab.now() + minute);
    let id = kage_core::ids::RequestId::new();
    match lab
        .pipeline
        .fetch_for_job(id, job(Engine::Chromium), None, stop.clone())
        .await
        .unwrap()
    {
        JobFetch::Deferred(deferred) => {
            assert_eq!(deferred.reason, Refusal::NoPersona);
            assert!(deferred.retry_at.is_some());
        }
        other => panic!("deferred, not {other:?}"),
    }
    // Nobody here ever gets a firefox.
    let id = kage_core::ids::RequestId::new();
    match lab
        .pipeline
        .fetch_for_job(id, job(Engine::Firefox), None, stop.clone())
        .await
        .unwrap()
    {
        JobFetch::Finished(report) => {
            assert_eq!(report.reason.as_deref(), Some("no_persona"));
            assert_eq!(report.retry_at, None);
        }
        other => panic!("finished, not {other:?}"),
    }
    assert_eq!(lab.received("/page").await.len(), 0);

    let persona = lab.make_persona(proxy).await;
    let served = lab.pipeline.fetch(http("/page")).await.unwrap();
    assert_eq!(served.outcome, Outcome::Ok, "{:?}", served.reason);

    // Retired, its proxy gets another at the next sweep.
    lab.manager.retire(persona.id, "operator").await.unwrap();
    let refused = lab.pipeline.fetch(http("/page")).await.unwrap();
    assert_eq!(refused.reason.as_deref(), Some("no_persona"));
    assert!(refused.retry_at.is_some());
    lab.shut_down().await;
}

/// F674: the forwarder refused every new connection of a persona that an
/// operator had retired or replaced, though a page of it was under way. Every
/// other persona that is gone or cooling gets none, nor does one whose
/// address is another persona's too.
#[tokio::test]
async fn only_a_persona_an_operator_let_go_keeps_its_way_out() {
    let mut lab = Lab::start(6, 149, FAST).await;
    // Looked up anew: an answer is kept for five seconds.
    let route = async |lab: &Lab, id| {
        let routes = PoolRoutes::new(lab.store().clone(), Arc::clone(&lab.pool));
        routes.upstream(id).await.map(|_| ())
    };
    let gone = Err(RouteRefusal::PersonaNotActive);
    let ids: Vec<PersonaId> = lab.personas.iter().map(|persona| persona.id).collect();
    for (id, reason, expected) in [
        (ids[0], REASON_OPERATOR, Ok(())),
        (ids[1], REASON_REGENERATED, Ok(())),
        (ids[2], REASON_EXIT_SHARED, gone),
        (ids[3], REASON_PROXY_RETIRED, gone),
        (ids[4], REASON_DECLARATION_CHANGED, gone),
    ] {
        assert_eq!(route(&lab, id).await, Ok(()));
        lab.manager.retire(id, reason).await.unwrap();
        assert_eq!(route(&lab, id).await, expected, "{reason}");
    }
    // A self-test ends the first two, and goes out as the persona (F682).
    for (reason, expected) in [
        (CoolingReason::SelftestFailed, Ok(())),
        (CoolingReason::GeoChanged, Ok(())),
        (CoolingReason::ProxyBackoff, gone),
    ] {
        let cools = |persona: &mut Persona| {
            persona.state = PersonaState::Cooling;
            persona.cooling_reason = Some(reason);
        };
        let personas = lab.store().personas();
        personas.modify(ids[5], cools).await.unwrap().unwrap();
        assert_eq!(route(&lab, ids[5]).await, expected, "{reason}");
    }

    // Its proxy turns out to leave by the address of the one before it.
    let shared = lab.probe_ok(lab.personas[1].proxy_id, 0).await;
    assert!(shared.exit_shared() && shared.state.is_usable());
    assert_eq!(route(&lab, ids[1]).await, gone);
    assert_eq!(route(&lab, ids[0]).await, Ok(()));
    lab.shut_down().await;
}

/// A page of level 1 that the site leads on to another host after longer than
/// the forwarder keeps a route, and what became of it when `change` was made
/// to its persona meanwhile.
async fn led_on_after(change: impl AsyncFnOnce(&Lab, PersonaId)) -> FetchReport {
    const OTHER: &str = "other.kage.test";
    let mut lab = Lab::start(1, 149, FAST).await;
    let on = ResponseTemplate::new(302)
        .insert_header("location", format!("http://{OTHER}/there"))
        .set_delay(Duration::from_secs(7));
    serve(&lab, "/go", on).await;
    serve(&lab, "/there", page("The other shop")).await;
    let persona = lab.personas[0].clone();
    lab.proxy_of(&persona)
        .route(&format!("{OTHER}:80"), *lab.site.address());

    let order = FetchOrder {
        max_retries: Some(0),
        ..http("/go")
    };
    let meanwhile = async {
        let asked = async {
            while lab.received("/go").await.is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        let asked = tokio::time::timeout(Duration::from_secs(30), asked).await;
        asked.expect("the site was asked");
        change(&lab, persona.id).await;
    };
    let (report, ()) = tokio::join!(lab.pipeline.fetch(order), meanwhile);
    lab.shut_down().await;
    report.unwrap()
}

/// F674: a page of level 1 is not cut when its persona is replaced, and the
/// new persona is not at the same address before it is over.
#[tokio::test]
async fn a_new_persona_waits_for_a_level_1_page_of_the_one_before() {
    const PAGE_TAKES: Duration = Duration::from_secs(3);
    let mut lab = Lab::start(1, 149, FAST).await;
    serve(&lab, "/slow", page("Slow").set_delay(PAGE_TAKES)).await;
    let old = lab.personas[0].id;
    let asked_at = tokio::time::Instant::now();
    let replaced = async {
        let asked = async {
            while lab.received("/slow").await.is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        let asked = tokio::time::timeout(Duration::from_secs(30), asked).await;
        asked.expect("the site was asked");
        let new = lab.manager.regenerate(old).await.unwrap();
        let way = lab.manager.egress(&new, Via::Http).await;
        way.unwrap();
        asked_at.elapsed()
    };
    let (report, waited) = tokio::join!(lab.pipeline.fetch(http("/slow")), replaced);
    let report = report.unwrap();
    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    assert_eq!(report.attempts.len(), 1);
    // The site answered no sooner than that.
    assert!(waited >= PAGE_TAKES, "{waited:?}");
    lab.shut_down().await;
}

/// F674: a redirect to another host, on the page of a persona that was
/// retired meanwhile, ended `connection_failed` and counted against the site.
#[tokio::test]
async fn a_page_under_way_ends_when_its_persona_is_retired_and_says_so_when_it_cools() {
    let (retired, cooled) = tokio::join!(
        Box::pin(led_on_after(async |lab, id| {
            lab.manager.retire(id, REASON_OPERATOR).await.unwrap();
        })),
        Box::pin(led_on_after(async |lab, id| {
            let cools = |persona: &mut Persona| {
                persona.state = PersonaState::Cooling;
                persona.cooling_reason = Some(CoolingReason::ProxyBackoff);
            };
            let personas = lab.store().personas();
            personas.modify(id, cools).await.unwrap().unwrap();
        })),
    );
    assert_eq!(retired.outcome, Outcome::Ok, "{:?}", retired.reason);
    assert_eq!(retired.attempts.len(), 1);

    assert_eq!(cooled.outcome, Outcome::ProviderError);
    let attempt = &cooled.attempts[0];
    assert_eq!(attempt.reason.as_deref(), Some("persona_gone"));
    let last = cooled.last.as_ref().unwrap();
    assert_eq!(last.courtesy, Courtesy::NotTheSite);
}

/// QA round three, flows-02 (F156 on the road it was made for): every proxy
/// of a pool of three is in backoff, and the persona manager cools each
/// persona for it (`cooling`, `proxy_backoff`). The view the planner reads
/// says when each comes back, so work is told the end of the first
/// backoff; before, a cooling persona had no `ready_at` and every look was
/// "a minute on".
#[tokio::test]
async fn work_that_waits_for_every_proxys_backoff_is_told_when_the_first_one_ends() {
    let mut lab = Lab::start(3, 149, FAST).await;
    serve(&lab, "/page", page("The shop")).await;
    for persona in &lab.personas {
        let mut at = lab.now();
        for _ in 0..8 {
            let after = lab
                .pool
                .record_probe(
                    persona.proxy_id,
                    &ProbeReport {
                        at,
                        exit: Err(HealthFailure::Unreachable),
                        leak: None,
                        geo: None,
                    },
                )
                .await
                .unwrap()
                .unwrap();
            if after.state == ProxyState::Backoff {
                break;
            }
            at += jiff::SignedDuration::from_secs(30);
        }
    }
    let live = lab.pool.live().await.unwrap();
    assert!(
        live.iter().all(|proxy| proxy.state == ProxyState::Backoff),
        "{:?}",
        live.iter().map(|proxy| proxy.state).collect::<Vec<_>>()
    );
    let first = live
        .iter()
        .filter_map(|proxy| proxy.backoff_until)
        .min()
        .unwrap();
    assert!(first > lab.now());

    // The persona manager cools every persona for its proxy's backoff, as
    // a running server does on the pool's events.
    for persona in &lab.personas {
        lab.manager
            .handle(&kage_proxy::PoolEvent::StateChanged {
                proxy: persona.proxy_id,
                from: ProxyState::Degraded,
                to: ProxyState::Backoff,
            })
            .await
            .unwrap();
    }
    for persona in &lab.personas {
        let stored = lab
            .store()
            .personas()
            .get(persona.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored.state, PersonaState::Cooling);
        assert_eq!(stored.cooling_reason, Some(CoolingReason::ProxyBackoff));
    }
    let views = lab.backend.personas().await.unwrap();
    assert!(views.iter().all(|view| !view.ready), "{views:?}");
    assert!(
        views.iter().all(|view| view.ready_at.is_some()),
        "{views:?}"
    );

    let refused = lab.pipeline.fetch(http("/page")).await.unwrap();
    assert_eq!(refused.reason.as_deref(), Some("no_persona"));
    assert_eq!(refused.retry_at, Some(first));
    let (_keep, stop) = tokio::sync::watch::channel(false);
    let job = FetchOrder::get(Lab::url("/page"), Priority::Job);
    match lab
        .pipeline
        .fetch_for_job(kage_core::ids::RequestId::new(), job, None, stop)
        .await
        .unwrap()
    {
        JobFetch::Deferred(deferred) => {
            assert_eq!(deferred.reason, Refusal::NoPersona);
            assert_eq!(deferred.retry_at, Some(first));
        }
        other => panic!("deferred, not {other:?}"),
    }
    assert_eq!(lab.received("/page").await.len(), 0);

    // #76's review: a backoff that is extended is told by its new end. The
    // first proxy's backoff ends (an operator's check) and its probe fails
    // again: a longer backoff.
    let extended = live
        .iter()
        .find(|proxy| proxy.backoff_until == Some(first))
        .unwrap()
        .id;
    lab.pool.end_backoff(extended).await.unwrap();
    let after = lab
        .pool
        .record_probe(
            extended,
            &ProbeReport {
                at: first,
                exit: Err(HealthFailure::Unreachable),
                leak: None,
                geo: None,
            },
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after.state, ProxyState::Backoff);
    assert!(
        after.backoff_until.is_some_and(|until| until > first),
        "{after:?}"
    );
    let next = lab
        .pool
        .live()
        .await
        .unwrap()
        .iter()
        .filter_map(|proxy| proxy.backoff_until)
        .min()
        .unwrap();
    assert!(next > first);
    let refused = lab.pipeline.fetch(http("/page")).await.unwrap();
    assert_eq!(refused.reason.as_deref(), Some("no_persona"));
    assert_eq!(refused.retry_at, Some(next));

    // A backoff that is cleared: the proxy passes its probes, the persona
    // manager makes its persona active again, and the page is read.
    let cleared = lab
        .personas
        .iter()
        .find(|persona| persona.proxy_id == extended)
        .unwrap()
        .proxy_id;
    let mut at = after.backoff_until.unwrap();
    let mut state = ProxyState::Backoff;
    for _ in 0..8 {
        let passed = lab
            .pool
            .record_probe(
                cleared,
                &ProbeReport {
                    at,
                    exit: Ok(ExitObservation {
                        ip: "192.0.2.10".parse().unwrap(),
                        latency_ms: 3,
                        connect_ms: None,
                        tls_ms: None,
                    }),
                    leak: Some(false),
                    geo: None,
                },
            )
            .await
            .unwrap()
            .unwrap();
        state = passed.state;
        if state.is_usable() {
            break;
        }
        at += jiff::SignedDuration::from_secs(30);
    }
    assert!(state.is_usable(), "{state:?}");
    lab.manager
        .handle(&kage_proxy::PoolEvent::StateChanged {
            proxy: cleared,
            from: ProxyState::Backoff,
            to: state,
        })
        .await
        .unwrap();
    let views = lab.backend.personas().await.unwrap();
    let back: Vec<_> = views.iter().filter(|view| view.ready).collect();
    assert_eq!(back.len(), 1, "{views:?}");
    assert_eq!(back[0].ready_at, None);
    let served = lab.pipeline.fetch(http("/page")).await.unwrap();
    assert_eq!(served.outcome, Outcome::Ok, "{:?}", served.reason);
    lab.shut_down().await;
}

#[tokio::test]
async fn a_suspected_outage_of_the_pool_holds_its_dead_proxies_and_work_waits_it_out() {
    // F169 (pool-02): in a pool of four or more the outage guard of spec
    // §7.3 freezes the counters, so no proxy reaches backoff and every
    // persona used to stay ready: work was spent on dead proxies and failed
    // `proxy_failed`. A proxy whose latest probe failed under the guard is
    // held as one in backoff, and the work waits as F107 has it.
    let mut lab = Lab::start(5, 149, FAST).await;
    serve(&lab, "/page", page("The shop")).await;
    let failed = ProbeReport {
        at: lab.now(),
        exit: Err(HealthFailure::Unreachable),
        leak: None,
        geo: None,
    };
    for persona in &lab.personas {
        lab.pool
            .record_probe(persona.proxy_id, &failed)
            .await
            .unwrap();
    }
    let live = lab.pool.live().await.unwrap();
    assert!(kage_proxy::outage_suspected(&live));
    // Frozen: the first two failures counted, the rest did not; none is in
    // backoff by state.
    assert!(
        live.iter().all(|proxy| proxy.state.is_usable()),
        "{:?}",
        live.iter().map(|proxy| proxy.state).collect::<Vec<_>>()
    );
    let views = lab.backend.personas().await.unwrap();
    assert_eq!(views.len(), 5);
    assert!(views.iter().all(|view| !view.ready), "{views:?}");

    // A caller who waits for the page is told when to ask again, and
    // nothing went out.
    let refused = lab.pipeline.fetch(http("/page")).await.unwrap();
    assert_eq!(refused.outcome, Outcome::ProviderError);
    assert_eq!(refused.reason.as_deref(), Some("no_persona"));
    assert!(refused.retry_at.is_some());
    assert_eq!(refused.attempts, []);
    // A job's page is put off, not failed.
    let (_keep, stop) = tokio::sync::watch::channel(false);
    let job = FetchOrder::get(Lab::url("/page"), Priority::Job);
    match lab
        .pipeline
        .fetch_for_job(kage_core::ids::RequestId::new(), job, None, stop)
        .await
        .unwrap()
    {
        JobFetch::Deferred(deferred) => {
            assert_eq!(deferred.reason, Refusal::NoPersona);
            assert!(deferred.retry_at.is_some());
        }
        other => panic!("deferred, not {other:?}"),
    }
    assert_eq!(lab.received("/page").await.len(), 0);

    // Two proxies answer again: three of five still fail, the guard holds,
    // and only the two that answered carry.
    for number in 0..2_u8 {
        lab.probe_ok(lab.personas[usize::from(number)].proxy_id, number)
            .await;
    }
    assert!(kage_proxy::outage_suspected(
        &lab.pool.live().await.unwrap()
    ));
    let ready: Vec<PersonaId> = lab
        .backend
        .personas()
        .await
        .unwrap()
        .into_iter()
        .filter(|view| view.ready)
        .map(|view| view.id)
        .collect();
    let back = [lab.personas[0].id, lab.personas[1].id];
    assert_eq!(ready.len(), 2);
    assert!(ready.iter().all(|id| back.contains(id)), "{ready:?}");
    let served = lab.pipeline.fetch(http("/page")).await.unwrap();
    assert_eq!(served.outcome, Outcome::Ok, "{:?}", served.reason);
    assert_eq!(served.attempts.len(), 1);
    assert!(back.contains(&served.attempts[0].persona_id.unwrap()));
    lab.shut_down().await;
}

#[tokio::test]
async fn under_a_suspected_outage_level_0_waits_for_its_sites_exit() {
    // F193 (the review of #50): a site's plain exit at level 0 is held by a
    // suspected outage as a persona's proxy is (F169). The fetch is told to
    // ask again, the forwarder relays nothing through the held exit, and
    // when the exit answers again level 0 leaves through it, never through
    // another address.
    let mut lab = Lab::start(5, 149, FAST).await;
    serve(&lab, "/plain", page("The shop")).await;
    // The site's exit is its scout's proxy, chosen at its first page.
    let first = lab
        .pipeline
        .fetch(at(Level::Plain, "/plain"))
        .await
        .unwrap();
    assert_eq!(first.outcome, Outcome::Ok, "{:?}", first.reason);
    let site = kage_crawl::site::of_host(SITE);
    let scout = persona_of(&lab, lab.backend.scout(&site).await.unwrap().unwrap());
    let exit = lab.backend.plain_exit(scout.id).await.unwrap();
    assert_eq!(exit, Some(scout.proxy_id));

    let failed = ProbeReport {
        at: lab.now(),
        exit: Err(HealthFailure::Unreachable),
        leak: None,
        geo: None,
    };
    for persona in &lab.personas {
        lab.pool
            .record_probe(persona.proxy_id, &failed)
            .await
            .unwrap();
    }
    let live = lab.pool.live().await.unwrap();
    assert!(kage_proxy::outage_suspected(&live));
    assert!(live.iter().all(|proxy| proxy.state.is_usable()));
    assert_eq!(lab.backend.plain_exit(scout.id).await.unwrap(), None);

    // Level 0 waits, with a time to ask again, and nothing goes out.
    let waiting = lab
        .pipeline
        .fetch(at(Level::Plain, "/plain"))
        .await
        .unwrap();
    assert_eq!(waiting.outcome, Outcome::ProviderError);
    assert_eq!(waiting.reason.as_deref(), Some("plain_exit_unavailable"));
    assert!(waiting.retry_at.is_some());
    assert_eq!(waiting.attempts, []);
    assert_eq!(lab.received("/plain").await.len(), 1);
    // The forwarder relays nothing through the held exit either.
    let route = kage_scheduler::PlainRoute::Pool(scout.proxy_id);
    let head = plain_tunnel(&lab, route).await;
    assert!(head.starts_with("HTTP/1.1 403 "), "{head}");

    // The exit answers again; the guard still holds over the four others,
    // and level 0 leaves through its own exit.
    lab.probe_ok(scout.proxy_id, 0).await;
    assert!(kage_proxy::outage_suspected(
        &lab.pool.live().await.unwrap()
    ));
    let served = lab
        .pipeline
        .fetch(at(Level::Plain, "/plain"))
        .await
        .unwrap();
    assert_eq!(served.outcome, Outcome::Ok, "{:?}", served.reason);
    assert_eq!(lab.received("/plain").await.len(), 2);
    assert_eq!(lab.proxy_of(&scout).plain().len(), 2);
    let head = plain_tunnel(&lab, route).await;
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    lab.shut_down().await;
}

/// Asks the forwarder for a tunnel as a plain client of `route`; the head
/// of the answer.
async fn plain_tunnel(lab: &Lab, route: kage_scheduler::PlainRoute) -> String {
    let mut stream = TcpStream::connect(lab.forwarder.local_addr())
        .await
        .unwrap();
    let credential = basic(&route.username(), &lab.tokens.plain_token(route));
    stream
        .write_all(
            format!(
                "CONNECT {SITE}:80 HTTP/1.1\r\nHost: {SITE}:80\r\nProxy-Authorization: {credential}\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut answer = Vec::new();
    let mut chunk = [0_u8; 1024];
    while !answer.windows(4).any(|window| window == b"\r\n\r\n") {
        match tokio::time::timeout(Duration::from_secs(3), stream.read(&mut chunk)).await {
            Ok(Ok(read)) if read > 0 => answer.extend_from_slice(&chunk[..read]),
            _ => break,
        }
    }
    String::from_utf8_lossy(&answer).into_owned()
}

/// Asks the forwarder for a tunnel as a persona; the head of the answer.
async fn tunnel_as(lab: &Lab, persona: PersonaId) -> String {
    let mut stream = TcpStream::connect(lab.forwarder.local_addr())
        .await
        .unwrap();
    // As the lab's forwarder hands it out (F241).
    let handed = lab
        .forwarder
        .egress()
        .endpoint_for(persona, ProxyId::new(), Via::Http);
    let credential = basic(handed.username.expose(), handed.password.expose());
    stream
        .write_all(
            format!(
                "CONNECT {SITE}:80 HTTP/1.1\r\nHost: {SITE}:80\r\nProxy-Authorization: {credential}\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut answer = Vec::new();
    let mut chunk = [0_u8; 1024];
    while !answer.windows(4).any(|window| window == b"\r\n\r\n") {
        match tokio::time::timeout(Duration::from_secs(3), stream.read(&mut chunk)).await {
            Ok(Ok(read)) if read > 0 => answer.extend_from_slice(&chunk[..read]),
            _ => break,
        }
    }
    String::from_utf8_lossy(&answer).into_owned()
}

#[tokio::test]
async fn the_forwarder_relays_only_for_personas_that_may_send() {
    let mut lab = Lab::start(3, 149, FAST).await;
    let (active, failing) = (lab.personas[0].clone(), lab.personas[1].clone());

    // A persona whose proxy carries traffic.
    let head = tunnel_as(&lab, active.id).await;
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    assert_eq!(lab.proxy_of(&active).tunnels().len(), 1);

    // One whose proxy went into backoff: nothing of it leaves, not even a
    // browser's background traffic.
    let mut state = ProxyState::Healthy;
    for _ in 0..30 {
        let report = ProbeReport {
            at: lab.now(),
            exit: Err(HealthFailure::Unreachable),
            leak: None,
            geo: None,
        };
        let proxy = lab
            .pool
            .record_probe(failing.proxy_id, &report)
            .await
            .unwrap()
            .unwrap();
        state = proxy.state;
        if state == ProxyState::Backoff {
            break;
        }
    }
    assert_eq!(state, ProxyState::Backoff);
    let head = tunnel_as(&lab, failing.id).await;
    assert!(head.starts_with("HTTP/1.1 403 "), "{head}");
    assert_eq!(lab.proxy_of(&failing).seen().len(), 0);

    // A credential that is well formed for a persona that does not exist.
    let nobody = PersonaId::from_uuid(Uuid::now_v7());
    let head = tunnel_as(&lab, nobody).await;
    assert!(head.starts_with("HTTP/1.1 403 "), "{head}");

    // And the scheduler does not send work to the persona in backoff.
    serve(&lab, "/page", page("The shop")).await;
    for _ in 0..3 {
        let report = lab.pipeline.fetch(http("/page")).await.unwrap();
        assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
        assert_ne!(report.attempts[0].persona_id, Some(failing.id));
    }
    lab.shut_down().await;
}

#[tokio::test]
async fn what_the_forwarder_counted_is_kept_by_the_hour_and_judged_against_the_cap() {
    let mut lab = Lab::start(1, 149, FAST).await;
    serve(&lab, "/page", page("The shop")).await;
    let report = lab.pipeline.fetch(http("/page")).await.unwrap();
    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    let persona = lab.personas[0].clone();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (sent, received) = lab.proxies[0].bytes();

    let ledger = Arc::new(StoreLedger::new(lab.store().clone(), Arc::clone(&lab.pool)));
    let budget_of = |cap_bytes: u64, hard_stop: bool| {
        let ledger: Arc<dyn Ledger> = ledger.clone();
        let alerts: Arc<dyn AlertSink> = lab.alerts.clone();
        Bandwidth::new(
            Arc::clone(lab.forwarder.meter()),
            ledger,
            BudgetRules {
                cap_bytes,
                warn_at: 0.8,
                hard_stop,
            },
            alerts,
            Arc::clone(lab.pool.clock()),
        )
    };
    let roomy = budget_of(250_000_000_000, true);

    roomy.flush().await.unwrap();

    // In the store: by the hour, per persona and per domain.
    let term = ledger.term(lab.now());
    assert!(term.start <= lab.now() && lab.now() < term.end);
    let bandwidth = lab.store().bandwidth();
    let total = bandwidth.total_since(term.start, Exit::Pool).await.unwrap();
    assert_eq!((total.bytes_up, total.bytes_down), (sent, received));
    let by_persona = bandwidth.by_persona_since(term.start).await.unwrap();
    assert_eq!(by_persona.len(), 1);
    assert_eq!(by_persona[0].0, persona.id);
    let by_domain = bandwidth.by_domain_since(term.start, 10).await.unwrap();
    assert_eq!(by_domain.len(), 1);
    assert_eq!(by_domain[0].0, SITE);
    assert_ne!(by_domain[0].0, IDLE_DOMAIN);

    let budget = roomy.assess().await.unwrap();
    assert_eq!(budget.counted_bytes, sent + received);
    assert_eq!(budget.level, BudgetLevel::Ok);
    assert!(!budget.stop);

    // With a cap this page already passed, everything stops: the
    // scheduler refuses, the forwarder relays nothing new, the browsers
    // are closed.
    let tight = budget_of(1_000, true);
    let budget = tight.assess().await.unwrap();
    assert_eq!(budget.level, BudgetLevel::Exhausted);
    assert!(budget.stop);
    assert!(
        lab.alerts
            .kinds()
            .contains(&AlertKind::BandwidthBudgetExhausted)
    );
    lab.scheduler.set_bandwidth_stop(budget.stop);
    lab.forwarder.set_stop(Some("bandwidth_exhausted"));
    lab.manager.contexts().close_all().await;
    let refused = lab.pipeline.fetch(http("/page")).await.unwrap();
    assert_eq!(refused.reason.as_deref(), Some("bandwidth_exhausted"));
    let head = tunnel_as(&lab, persona.id).await;
    assert!(head.starts_with("HTTP/1.1 403 "), "{head}");

    // An alert that is on record for the term is not raised again by a
    // process that starts later.
    for kind in [
        AlertKind::BandwidthBudgetWarning,
        AlertKind::BandwidthBudgetExhausted,
    ] {
        let alert = Alert::new(kind, AlertSeverity::Warning, "on record", json!({})).at(lab.now());
        lab.store()
            .health_events()
            .record_alert(SubjectKind::System, &alert)
            .await
            .unwrap();
    }
    let before = lab.alerts.alerts().len();
    let restarted = budget_of(1_000, true);
    assert!(restarted.assess().await.unwrap().stop);
    assert_eq!(lab.alerts.alerts().len(), before);
    lab.shut_down().await;
}

#[tokio::test]
async fn a_page_that_stopped_answering_is_its_failure_and_no_empty_page() {
    let mut lab = Lab::start(2, 149, FAST).await;
    // The sidecar's answer for a page whose renderer stopped answering its
    // reads (F103): the response came (200), nothing of the page was read.
    lab.chromium.with(|sidecar| {
        sidecar.next_pages.push_back(json!({
            "status": 200,
            "title": null,
            "dom_html": null,
            "raw_body": null,
            "error": {
                "code": "timeout",
                "message": "the page did not answer a read within 10000 ms: its renderer is stuck",
                "net_error": null,
            },
        }));
    });

    let report = lab.pipeline.fetch(get("/spin")).await.unwrap();

    // Not an empty page the site served (a soft block that would cool the
    // persona): the attempt is what failed, and another one is made.
    let first = &report.attempts[0];
    assert_eq!(first.outcome, Outcome::Timeout, "{report:?}");
    assert_eq!(first.block, None);
    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    let facts = lab.backend.facts(SITE).await.unwrap();
    assert_eq!(
        facts.states[&first.persona_id.unwrap()].cooldown_until,
        None
    );
    assert_eq!(facts.breaker, None);
    lab.shut_down().await;
}

/// QA round three's browser-02: an `https` page whose answer was an empty
/// `404` (or `451`), which the browser replaced with its own error page.
/// Inside the tunnel only the site answers: the missing page is the site's
/// `ok` with its status, as at level 0 and as the same `404` with a body,
/// asked of no other persona.
#[tokio::test]
async fn the_sites_empty_error_answer_over_https_is_ok_with_its_status() {
    let mut lab = Lab::start(2, 1891, FAST).await;
    let at = format!("https://{SITE}/gone");
    for status in [404_u16, 451] {
        let at = at.clone();
        lab.chromium.with(move |sidecar| {
            sidecar.next_pages.push_back(json!({
                "final_url": at,
                "status": status,
                "title": null,
                "dom_html": null,
                "raw_body": null,
                "headers": [],
                "error": {
                    "code": "navigation_failed",
                    "message": format!("the browser could not load {at}: it answered with {status} and shows its own error page"),
                    "net_error": null,
                },
            }));
        });

        // The default retries: the site's verdict is asked of nobody else.
        let report = lab.pipeline.fetch(get("/gone")).await.unwrap();

        assert_eq!(report.attempts.len(), 1, "{status}: {report:?}");
        let first = &report.attempts[0];
        assert_eq!(first.outcome, Outcome::Ok, "{status}");
        assert_eq!(first.reason, None, "{status}");
        assert_eq!(first.status, Some(status));
        assert_eq!(first.block, None);
        assert_eq!(report.outcome, Outcome::Ok);
        assert_eq!(report.reason, None);
        assert_eq!(
            report.last.as_ref().and_then(|last| last.status),
            Some(status)
        );
        let facts = lab.backend.facts(SITE).await.unwrap();
        assert_eq!(
            facts.states[&first.persona_id.unwrap()].cooldown_until,
            None
        );
        assert_eq!(facts.breaker, None);
    }
    lab.shut_down().await;
}

/// QA round two's left-02 (F189): a plain `http://` page whose answer was
/// an empty `403`, which Firefox replaced with its own error page. Kage
/// cannot tell the proxy's refusal from the site's, so it is nobody's
/// block: the status the browser saw is reported, nothing of the page is
/// kept, no persona cools and the breaker counts nothing.
#[tokio::test]
async fn an_error_answer_the_browser_replaced_with_its_own_page_is_nobodys_block() {
    let mut lab = Lab::start(1, 189, FAST).await;
    let replaced = |status: u16| {
        json!({
            "status": status,
            "title": null,
            "dom_html": null,
            "raw_body": null,
            "headers": [],
            "error": {
                "code": "navigation_failed",
                "message": format!("the browser could not load http://{SITE}/refused: it answered with {status} and shows its own error page"),
                "net_error": null,
            },
        })
    };
    lab.chromium.with(|sidecar| {
        sidecar.next_pages.push_back(replaced(403));
    });

    let report = lab
        .pipeline
        .fetch(FetchOrder {
            max_retries: Some(0),
            ..get("/refused")
        })
        .await
        .unwrap();

    let first = &report.attempts[0];
    assert_eq!(first.outcome, Outcome::ProviderError, "{report:?}");
    assert_eq!(first.reason.as_deref(), Some("navigation_failed"));
    assert_eq!(first.status, Some(403));
    assert_eq!(first.block, None);
    assert_eq!(report.outcome, Outcome::ProviderError);
    assert_eq!(report.last.as_ref().and_then(|last| last.status), Some(403));
    assert_eq!(report.block, None);
    let facts = lab.backend.facts(SITE).await.unwrap();
    assert_eq!(
        facts.states[&first.persona_id.unwrap()].cooldown_until,
        None
    );
    assert_eq!(facts.breaker, None);
    lab.shut_down().await;
}

/// F89, D56: a human visit asks the browser to answer a consent dialog
/// with the recognisers of `consent-dialogs.yaml` in force, refusing
/// unless a site's policy says otherwise, which the browser is told of every
/// such site, as a visit may end at another than it was sent to (F313); a
/// still visit asks nothing, a policy of `leave` everywhere asks nothing,
/// and what the browser reports is kept with the result. A reload of the
/// recognisers reaches the next page.
#[tokio::test]
async fn a_human_visit_answers_a_consent_dialog_as_the_sites_policy_says() {
    let mut lab = Lab::start(3, 149, FAST).await;
    let dir = lab.policies.dir().to_path_buf();
    let consent_asked = |index: usize| {
        lab.chromium
            .with(|sidecar| sidecar.navigated[index]["behavior"]["consent"].clone())
    };

    // No recogniser configured: nothing is asked and nothing is reported.
    let before = lab.pipeline.fetch(get("/before")).await.unwrap();
    assert_eq!(before.outcome, Outcome::Ok, "{:?}", before.reason);
    assert_eq!(consent_asked(0), Value::Null);
    assert_eq!(before.visit.behavior.clone().unwrap().consent, None);

    // The shipped recognisers, reloaded: the next page refuses.
    let shipped = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../policies/consent-dialogs.yaml");
    std::fs::copy(&shipped, dir.join("consent-dialogs.yaml")).unwrap();
    lab.policies.reload().unwrap();
    let refused = lab.pipeline.fetch(get("/refused")).await.unwrap();
    let asked = consent_asked(1);
    assert_eq!(asked["answer"], "reject", "{asked}");
    assert_eq!(asked["sites"], serde_json::json!([]));
    assert_eq!(asked["look_ms"], 0);
    assert_eq!(asked["platforms"][0]["id"], "onetrust");
    assert!(asked["text"]["reject"].as_array().unwrap().len() > 10);
    let kept = refused.visit.behavior.clone().unwrap().consent.unwrap();
    assert_eq!(
        (
            kept.outcome.as_str(),
            kept.platform.as_deref(),
            kept.asked.as_str()
        ),
        ("answered", Some("onetrust"), "reject")
    );
    assert_eq!(kept.answered.as_deref(), Some("reject"));
    assert_eq!(kept.layer, Some(2));
    // A warm-up visit of the site asks the same (owner, 2026-12-21).
    let warm = lab.gate.consent().unwrap();
    assert_eq!(serde_json::to_value(&warm).unwrap(), asked);

    // A site whose policy accepts, and one whose policy leaves the dialog.
    std::fs::write(
        dir.join("domains.yaml"),
        FAST.replace(
            "domains: {}",
            &format!(
                "domains:\n  {SITE}:\n    consent: accept\n  other.test:\n    consent: leave\n"
            ),
        ),
    )
    .unwrap();
    lab.policies.reload().unwrap();
    let accepted = lab.pipeline.fetch(get("/accepted")).await.unwrap();
    let asked = consent_asked(2);
    assert_eq!(asked["answer"], "reject", "{asked}");
    assert_eq!(
        asked["sites"],
        serde_json::json!([
            { "domain": "other.test", "answer": "leave" },
            { "domain": SITE, "answer": "accept" },
        ])
    );
    let kept = accepted.visit.behavior.clone().unwrap().consent.unwrap();
    assert_eq!(kept.answered.as_deref(), Some("accept"));
    assert_eq!(
        serde_json::to_value(lab.gate.consent().unwrap()).unwrap(),
        asked
    );
    std::fs::write(
        dir.join("domains.yaml"),
        FAST.replace(
            "domains: {}",
            &format!("domains:\n  {SITE}:\n    consent: leave\n"),
        ),
    )
    .unwrap();
    lab.policies.reload().unwrap();
    let left = lab.pipeline.fetch(get("/left")).await.unwrap();
    assert_eq!(
        consent_asked(3)["sites"],
        serde_json::json!([{ "domain": SITE, "answer": "leave" }])
    );
    assert_eq!(left.visit.behavior.clone().unwrap().consent, None);

    // No site is answered: nothing is asked.
    std::fs::write(
        dir.join("domains.yaml"),
        FAST.replace(
            "active_hours: ignore",
            "active_hours: ignore, consent: leave",
        ),
    )
    .unwrap();
    lab.policies.reload().unwrap();
    lab.pipeline.fetch(get("/nowhere")).await.unwrap();
    assert_eq!(consent_asked(4), Value::Null);
    assert_eq!(lab.gate.consent(), None);

    // A still visit (level 2) sends no input, so it answers nothing.
    std::fs::write(dir.join("domains.yaml"), FAST).unwrap();
    lab.policies.reload().unwrap();
    let still = lab.pipeline.fetch(at(Level::Fast, "/still")).await.unwrap();
    assert_eq!(still.outcome, Outcome::Ok, "{:?}", still.reason);
    let last = lab.chromium.with(|sidecar| sidecar.navigated.len()) - 1;
    assert_eq!(consent_asked(last), Value::Null);
    assert_eq!(
        lab.chromium
            .with(|sidecar| sidecar.navigated[last]["behavior"]["mode"].clone()),
        "still"
    );
    lab.shut_down().await;
}

/// F422: whatever keeps a persona's browser from opening (its proxy cannot
/// be used, the sidecar is full, the browser does not start), the site was
/// asked nothing: the trial of a paused site goes back, so that the next
/// request is the trial at once, and no persona read a page there. A
/// browser that failed once it was open is a page as before.
#[tokio::test]
async fn an_attempt_whose_browser_did_not_open_is_none_of_the_sites() {
    let mut lab = Lab::start(3, 149, FAST).await;
    // The next read of the persona's own proxy finds none when `gone` says so.
    sqlx::raw_sql(
        "CREATE SEQUENCE asked;
         CREATE TABLE gone (at bigint);
         ALTER TABLE proxies RENAME TO proxies_kept;
         CREATE FUNCTION proxies_read() RETURNS SETOF proxies_kept LANGUAGE plpgsql AS $$
         BEGIN
             IF current_query() LIKE '%FROM proxies WHERE id = $1'
                AND nextval('asked') IN (SELECT at FROM gone) THEN
                 RETURN;
             END IF;
             RETURN QUERY SELECT * FROM proxies_kept;
         END $$;
         CREATE VIEW proxies AS SELECT * FROM proxies_read();",
    )
    .execute(lab.db.store.pool())
    .await
    .unwrap();
    let once = |host: &str| FetchOrder {
        max_retries: Some(0),
        ..FetchOrder::get(format!("http://{host}/a").parse().unwrap(), Priority::Sync)
    };

    for (host, reason) in [
        ("full.kage.test", "context_limit"),
        ("start.kage.test", "sidecar_error"),
        ("proxy.kage.test", "proxy_not_usable"),
    ] {
        lab.half_open(host).await;
        match reason {
            "context_limit" => lab.chromium.with(|sidecar| sidecar.capacity = 0),
            "sidecar_error" => lab.chromium.with(|sidecar| sidecar.not_starting = 1),
            _ => {
                sqlx::raw_sql("INSERT INTO gone SELECT nextval('asked') + 1")
                    .execute(lab.db.store.pool())
                    .await
                    .unwrap();
            }
        }
        let report = lab.pipeline.fetch(once(host)).await.unwrap();
        assert_eq!(report.outcome, Outcome::ProviderError, "{host}");
        assert_eq!(report.reason.as_deref(), Some(reason));
        assert_eq!(report.attempts.len(), 1, "{host}");
        let facts = lab.backend.facts(host).await.unwrap();
        assert_eq!(facts.breaker.unwrap().trial_started_at, None, "{host}");
        let failed = report.attempts[0].persona_id.unwrap();
        let state = facts.states.get(&failed);
        assert_eq!(state.map_or(0, |state| state.requests_today), 0, "{host}");
        assert_eq!(state.and_then(|state| state.last_request_at), None);

        lab.chromium.with(|sidecar| sidecar.capacity = 3);
        let report = lab.pipeline.fetch(once(host)).await.unwrap();
        assert_eq!(report.outcome, Outcome::Ok, "{host}: {:?}", report.reason);
        let facts = lab.backend.facts(host).await.unwrap();
        assert_eq!(facts.breaker.unwrap().state, BreakerState::Closed, "{host}");
    }

    // The browser is open, and its sidecar fails while the page is asked for.
    lab.chromium.with(|sidecar| sidecar.failing = true);
    let report = lab.pipeline.fetch(once("open.kage.test")).await.unwrap();
    assert_eq!(report.reason.as_deref(), Some("sidecar_error"));
    let facts = lab.backend.facts("open.kage.test").await.unwrap();
    let persona = report.attempts[0].persona_id.unwrap();
    assert_eq!(facts.states[&persona].requests_today, 1);
    lab.shut_down().await;
}

/// A sidecar replaced by one of another release while the server runs: the
/// next page asks nothing of it, and the persona is not blamed.
#[tokio::test]
async fn a_sidecar_replaced_by_one_of_another_contract_gets_no_visit() {
    let mut lab = Lab::start(1, 149, FAST).await;
    let once = || FetchOrder {
        max_retries: Some(0),
        ..at(Level::Human, "/a")
    };
    let speaks = |contract: &str| {
        lab.chromium.with(|sidecar| {
            contract.clone_into(&mut sidecar.contract);
            // Another container knows none of the contexts.
            sidecar.contexts.clear();
        });
    };
    let asked = || {
        lab.chromium
            .with(|sidecar| (sidecar.opened.len(), sidecar.navigated.len()))
    };
    let report = lab.pipeline.fetch(once()).await.unwrap();
    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    let before = asked();

    for other in ["1.18.0", "9.0.0"] {
        speaks(other);
        let report = lab.pipeline.fetch(once()).await.unwrap();
        assert_eq!(report.outcome, Outcome::ProviderError, "{other}");
        assert_eq!(report.reason.as_deref(), Some("other_contract"), "{other}");
        assert_eq!(asked(), before, "{other}");
    }

    speaks(kage_browser::contract::CONTRACT_VERSION);
    let report = lab.pipeline.fetch(once()).await.unwrap();
    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    lab.shut_down().await;
}

/// What a persona's browser asks the forwarder for while its page is loaded,
/// one request after the other, as the sidecar's hook of the next page or
/// flow. Each is answered, or its connection closed, before the next one.
fn browser_asks(lab: &Lab, persona: PersonaId, heads: Vec<String>) -> OnFlow {
    let handed = lab
        .forwarder
        .egress()
        .endpoint_for(persona, ProxyId::new(), Via::Browser);
    let credential = basic(handed.username.expose(), handed.password.expose());
    let forwarder = lab.forwarder.local_addr();
    // Runs on the mock sidecar's own thread, never on the forwarder's.
    OnFlow(Box::new(move || {
        use std::io::{Read, Write};
        for head in heads {
            let mut stream = std::net::TcpStream::connect(forwarder).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let host = head.split(' ').nth(1).unwrap();
            let head = format!(
                "{head} HTTP/1.1\r\nHost: {host}\r\nProxy-Authorization: {credential}\r\n\r\n"
            );
            stream.write_all(head.as_bytes()).unwrap();
            let mut answer = Vec::new();
            let _ = stream.read_to_end(&mut answer);
        }
    }))
}

/// F459: the same where the browser was open and the page's own tunnel was
/// kept from its site: the proxy refused the login, or could not be connected
/// to. Where the browser got anything else as far as the proxy, or the proxy
/// did not answer, the site may have been asked, and nothing goes back.
#[tokio::test]
async fn an_attempt_whose_browser_was_kept_out_is_none_of_the_sites() {
    let mut lab = Lab::start(1, 149, FAST).await;
    let persona = lab.personas[0].id;
    let failed = |url: &str| {
        json!({
            "url": url, "final_url": url, "status": null, "dom_html": null,
            "error": {
                "code": "proxy_failed",
                "message": "net::ERR_TUNNEL_CONNECTION_FAILED",
                "net_error": "ERR_TUNNEL_CONNECTION_FAILED",
            },
        })
    };
    let order = |url: &str, flow| FetchOrder {
        level: Level::Human,
        max_retries: Some(0),
        flow,
        ..FetchOrder::get(url.parse().unwrap(), Priority::Sync)
    };
    let connect = |host: &str| format!("CONNECT {host}:443");
    // Whether the site's trial is kept, and the persona's pages there.
    let booked = async |lab: &Lab, persona, host: &str| {
        let facts = lab.backend.facts(host).await.unwrap();
        let state = facts.states.get(&persona);
        let trial = facts.breaker.unwrap().trial_started_at.is_some();
        (trial, state.map_or(0, |state| state.requests_today))
    };
    let (back, kept) = ((false, 0), (true, 1));

    lab.proxies[0].refuse_login(true);
    for (host, asks, expected) in [
        ("login", vec![connect("login.kage.test")], back),
        // Asked twice, as a browser does with a credential refused.
        ("twice", vec![connect("twice.kage.test"); 2], back),
        // Something else went out besides, whose `407` may be a site's.
        (
            "beside",
            vec![
                connect("beside.kage.test"),
                "GET http://www.beside.kage.test/".to_owned(),
            ],
            kept,
        ),
        // Only a third party's tunnel was refused.
        ("third", vec![connect("cdn.kage.test")], kept),
    ] {
        let host = format!("{host}.kage.test");
        let url = format!("https://{host}/a");
        lab.half_open(&host).await;
        let hook = browser_asks(&lab, persona, asks);
        lab.chromium.with(|sidecar| {
            sidecar.next_pages.push_back(failed(&url));
            sidecar.on_flow = Some(hook);
        });
        let report = lab.pipeline.fetch(order(&url, None)).await.unwrap();
        assert_eq!(report.reason.as_deref(), Some("proxy_failed"), "{host}");
        assert_eq!(booked(&lab, persona, &host).await, expected, "{host}");
    }

    // A flow books every site it goes to: none was asked for anything when
    // its first page was kept out, and the first was when a later one is. (A
    // later site's trial goes back whenever the flow fails.)
    for (index, sites, expected) in [
        (0, ["one.kage.test", "two.kage.test"], [back, back]),
        (1, ["three.kage.test", "four.kage.test"], [kept, (false, 1)]),
    ] {
        let [first, second] = sites.map(|site| format!("https://{site}/a"));
        let steps = json!([
            { "action": "goto", "url": first },
            { "action": "goto", "url": second },
        ]);
        let plan = FlowPlan {
            actions: serde_json::from_value(steps).unwrap(),
            typos: false,
        };
        for site in sites {
            lab.half_open(site).await;
        }
        let hook = browser_asks(&lab, persona, vec![connect(sites[index])]);
        lab.chromium.with(|sidecar| {
            sidecar.next_flows.push_back(json!({
                "fail": {
                    "index": index,
                    "error": "proxy_failed: net::ERR_TUNNEL_CONNECTION_FAILED",
                },
                "final": failed(&format!("https://{}/a", sites[index])),
            }));
            sidecar.on_flow = Some(hook);
        });
        let order = order(&first, Some(plan));
        let report = lab.pipeline.fetch(order).await.unwrap();
        assert_eq!(report.reason.as_deref(), Some("proxy_failed"), "{index}");
        for (site, expected) in sites.into_iter().zip(expected) {
            assert_eq!(booked(&lab, persona, site).await, expected, "{site}");
        }
    }
    lab.shut_down().await;

    // A proxy that takes the connection and says nothing, and one that is not
    // there.
    let (nobody, _held) = nobody_listens();
    for (host, expected) in [("silent.kage.test", kept), ("gone.kage.test", back)] {
        let mut lab = Lab::start(1, 149, FAST).await;
        let persona = lab.personas[0].id;
        if expected == back {
            leave_by(&lab, 0, nobody).await;
        }
        lab.proxies[0].set_up(false);
        let url = format!("https://{host}/a");
        lab.half_open(host).await;
        let hook = browser_asks(&lab, persona, vec![connect(host)]);
        lab.chromium.with(|sidecar| {
            sidecar.next_pages.push_back(failed(&url));
            sidecar.on_flow = Some(hook);
        });
        let report = lab.pipeline.fetch(order(&url, None)).await.unwrap();
        assert_eq!(report.reason.as_deref(), Some("proxy_failed"), "{host}");
        assert_eq!(booked(&lab, persona, host).await, expected, "{host}");
        lab.shut_down().await;
    }
}

/// A port of this host where no connection is taken, as long as the socket is
/// held.
fn nobody_listens() -> (std::net::SocketAddr, tokio::net::TcpSocket) {
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    (socket.local_addr().unwrap(), socket)
}

/// Moves the proxy of a persona of the lab to `at`, for whoever looks it up
/// from now on.
async fn leave_by(lab: &Lab, persona: usize, at: std::net::SocketAddr) {
    sqlx::query("UPDATE proxies SET host = $1, port = $2 WHERE id = $3")
        .bind(at.ip().to_string())
        .bind(i32::from(at.port()))
        .bind(lab.personas[persona].proxy_id.as_uuid())
        .execute(lab.store().pool())
        .await
        .unwrap();
}

/// F459 at level 1: the client was made, and its proxy could not be connected
/// to, or may no longer be used by the time the forwarder looks it up.
#[tokio::test]
async fn an_attempt_whose_client_was_kept_out_is_none_of_the_sites() {
    let mut lab = Lab::start(2, 149, FAST).await;
    let fetch = async |lab: &Lab, host: &str| {
        lab.half_open(host).await;
        let order = FetchOrder {
            level: Level::Emulated,
            max_retries: Some(0),
            ..FetchOrder::get(format!("https://{host}/a").parse().unwrap(), Priority::Sync)
        };
        let report = lab.pipeline.fetch(order).await.unwrap();
        assert_eq!(report.reason.as_deref(), Some("proxy_failed"), "{host}");
        let persona = report.attempts[0].persona_id.unwrap();
        let facts = lab.backend.facts(host).await.unwrap();
        let state = facts.states.get(&persona);
        let trial = facts.breaker.unwrap().trial_started_at;
        assert_eq!(trial, None, "{host}");
        assert_eq!(state.map_or(0, |state| state.requests_today), 0, "{host}");
        assert_eq!(state.and_then(|state| state.last_request_at), None);
        persona
    };

    let (nobody, _held) = nobody_listens();
    for persona in 0..2 {
        leave_by(&lab, persona, nobody).await;
    }
    let first = fetch(&lab, "gone.kage.test").await;

    // The other persona's proxy is back where it was, and taken out of use
    // when its jar is read, which is as its client is made. The forwarder has
    // not looked that one up yet.
    let other = lab.personas.iter().position(|known| known.id != first);
    let other = other.unwrap();
    leave_by(&lab, other, lab.proxies[other].addr).await;
    sqlx::query("UPDATE personas SET wreq_profile = NULL WHERE id = $1")
        .bind(first.as_uuid())
        .execute(lab.store().pool())
        .await
        .unwrap();
    sqlx::raw_sql(
        "ALTER TABLE http_cookies RENAME TO http_cookies_kept;
         CREATE FUNCTION jars() RETURNS SETOF http_cookies_kept LANGUAGE plpgsql AS $$
         BEGIN
             UPDATE proxies SET state = 'backoff', backoff_until = now() + interval '1 h';
             RETURN QUERY SELECT * FROM http_cookies_kept;
         END $$;
         CREATE VIEW http_cookies AS SELECT * FROM jars();",
    )
    .execute(lab.store().pool())
    .await
    .unwrap();
    assert_ne!(fetch(&lab, "unusable.kage.test").await, first);
    assert!(lab.proxies.iter().all(|proxy| proxy.seen().is_empty()));
    lab.shut_down().await;
}

/// F450: the same at level 1 where the client was made and its proxy refused
/// the login for the tunnel to the site: another persona makes the trial at
/// once. The `407` of a plain page may be the site's own, and a proxy that
/// closes the connection does not say what went on, so those count.
#[tokio::test]
async fn an_attempt_whose_proxy_refused_the_login_is_none_of_the_sites() {
    let mut lab = Lab::start(3, 149, FAST).await;
    let fetch = async |lab: &Lab, url: &str, retries| {
        let order = FetchOrder {
            level: Level::Emulated,
            max_retries: Some(retries),
            ..FetchOrder::get(url.parse().unwrap(), Priority::Sync)
        };
        lab.pipeline.fetch(order).await.unwrap()
    };
    // The trial of the site's breaker, and what each persona of an attempt
    // is counted as there.
    let booked = async |lab: &Lab, host: &str, report: &FetchReport| {
        let facts = lab.backend.facts(host).await.unwrap();
        let pages: Vec<_> = report
            .attempts
            .iter()
            .map(|attempt| {
                assert_eq!(attempt.reason.as_deref(), Some("proxy_failed"), "{host}");
                let state = facts.states.get(&attempt.persona_id.unwrap());
                state.map_or((0, false), |state| {
                    (state.requests_today, state.last_request_at.is_some())
                })
            })
            .collect();
        (facts.breaker.unwrap().trial_started_at.is_some(), pages)
    };

    for proxy in &lab.proxies {
        proxy.refuse_login(true);
    }
    let host = "login.kage.test";
    lab.half_open(host).await;
    let report = fetch(&lab, &format!("https://{host}/a"), 1).await;
    // The second one was let through as the trial as well.
    assert_eq!(report.attempts.len(), 2);
    assert_ne!(report.attempts[0].persona_id, report.attempts[1].persona_id);
    assert_eq!(
        booked(&lab, host, &report).await,
        (false, vec![(0, false); 2])
    );

    lab.half_open(SITE).await;
    let report = fetch(&lab, Lab::url("/a").as_str(), 0).await;
    assert_eq!(booked(&lab, SITE, &report).await, (true, vec![(1, true)]));

    for proxy in &lab.proxies {
        proxy.refuse_login(false);
        proxy.set_up(false);
    }
    let host = "closed.kage.test";
    lab.half_open(host).await;
    let report = fetch(&lab, &format!("https://{host}/a"), 0).await;
    assert_eq!(booked(&lab, host, &report).await, (true, vec![(1, true)]));
    lab.shut_down().await;
}

/// F439: the same at level 1, where the persona's cookies cannot be read or
/// its proxy cannot be used: no client was made, so the site was asked
/// nothing. A client that was made and got no answer counts as before.
#[tokio::test]
async fn an_attempt_whose_client_was_not_made_is_none_of_the_sites() {
    let mut lab = Lab::start(3, 149, FAST).await;
    serve(&lab, "/start", page("The shop")).await;
    // The first jar cannot be read, and the next read of the persona's own
    // proxy finds none when `gone` says so.
    sqlx::raw_sql(
        "CREATE SEQUENCE jars_asked;
         ALTER TABLE http_cookies RENAME TO http_cookies_kept;
         CREATE FUNCTION jars() RETURNS SETOF http_cookies_kept LANGUAGE plpgsql AS $$
         BEGIN
             IF nextval('jars_asked') = 1 THEN
                 RAISE EXCEPTION 'not this one' USING ERRCODE = '22000';
             END IF;
             RETURN QUERY SELECT * FROM http_cookies_kept;
         END $$;
         CREATE VIEW http_cookies AS SELECT * FROM jars();
         CREATE SEQUENCE asked;
         CREATE TABLE gone (at bigint);
         ALTER TABLE proxies RENAME TO proxies_kept;
         CREATE FUNCTION proxies_read() RETURNS SETOF proxies_kept LANGUAGE plpgsql AS $$
         BEGIN
             IF current_query() LIKE '%FROM proxies WHERE id = $1'
                AND nextval('asked') IN (SELECT at FROM gone) THEN
                 RETURN;
             END IF;
             RETURN QUERY SELECT * FROM proxies_kept;
         END $$;
         CREATE VIEW proxies AS SELECT * FROM proxies_read();",
    )
    .execute(lab.db.store.pool())
    .await
    .unwrap();
    // The personas' pages of the site and when each last asked it.
    let read = async |lab: &Lab| {
        let facts = lab.backend.facts(SITE).await.unwrap();
        let mut read: Vec<_> = facts
            .states
            .values()
            .filter(|state| state.requests_today > 0 || state.last_request_at.is_some())
            .map(|state| {
                (
                    state.persona_id,
                    state.requests_today,
                    state.last_request_at,
                )
            })
            .collect();
        read.sort();
        (read, facts.breaker)
    };

    // The trial goes back, and another persona makes it, at level 1 still.
    lab.half_open(SITE).await;
    let report = lab.pipeline.fetch(http("/start")).await.unwrap();
    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    let made: Vec<_> = report
        .attempts
        .iter()
        .map(|attempt| (attempt.render, attempt.reason.as_deref()))
        .collect();
    let failed = Some("http_client");
    assert_eq!(made, [(Render::Http, failed), (Render::Http, None)]);
    let reader = report.attempts[1].persona_id.unwrap();
    assert_ne!(report.attempts[0].persona_id, Some(reader));
    let (before, breaker) = read(&lab).await;
    assert_eq!(breaker.unwrap().state, BreakerState::Closed);
    assert_eq!(before.len(), 1);
    assert_eq!((before[0].0, before[0].1), (reader, 1));

    // With no retry left the site is as it was, but for the pause.
    lab.half_open(SITE).await;
    sqlx::raw_sql("INSERT INTO gone SELECT nextval('asked') + 1")
        .execute(lab.db.store.pool())
        .await
        .unwrap();
    let once = |path: &str| FetchOrder {
        max_retries: Some(0),
        ..http(path)
    };
    let report = lab.pipeline.fetch(once("/start")).await.unwrap();
    assert_eq!(report.reason.as_deref(), Some("proxy_not_usable"));
    assert_eq!(report.attempts.len(), 1);
    let (after, breaker) = read(&lab).await;
    assert_eq!(after, before);
    let breaker = breaker.unwrap();
    assert_eq!(breaker.state, BreakerState::Open);
    assert_eq!(breaker.trial_started_at, None);
    assert_eq!(lab.site.received_requests().await.unwrap().len(), 1);

    // The client is made, and its proxy opens no way to the site.
    let nowhere = "nowhere.kage.test";
    let once_at = |host: &str| FetchOrder {
        level: Level::Emulated,
        max_retries: Some(0),
        ..FetchOrder::get(format!("https://{host}/a").parse().unwrap(), Priority::Sync)
    };
    let report = lab.pipeline.fetch(once_at(nowhere)).await.unwrap();
    assert_eq!(
        report.outcome,
        Outcome::ProviderError,
        "{:?}",
        report.reason
    );
    let persona = report.attempts[0].persona_id.unwrap();
    let facts = lab.backend.facts(nowhere).await.unwrap();
    assert_eq!(facts.states[&persona].requests_today, 1);

    // The persona loses its http path between its choice and its attempt.
    let lost = "lost.kage.test";
    sqlx::raw_sql(
        "CREATE FUNCTION lose() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
             UPDATE personas SET wreq_profile = NULL WHERE id = NEW.persona_id;
             RETURN NULL;
         END $$;
         CREATE TRIGGER lose AFTER INSERT ON persona_domain_state FOR EACH ROW
             WHEN (NEW.domain = 'lost.kage.test') EXECUTE FUNCTION lose();",
    )
    .execute(lab.db.store.pool())
    .await
    .unwrap();
    lab.half_open(lost).await;
    let report = lab.pipeline.fetch(once_at(lost)).await.unwrap();
    assert_eq!(report.reason.as_deref(), Some("no_http_path"));
    let persona = report.attempts[0].persona_id.unwrap();
    let facts = lab.backend.facts(lost).await.unwrap();
    assert_eq!(facts.states[&persona].requests_today, 0);
    assert_eq!(facts.breaker.unwrap().trial_started_at, None);
    lab.shut_down().await;
}

/// The database says which proxy the attempt has and does not answer when the
/// forwarder asks the same a moment later. The proxy is as good as ever: the
/// attempt was `proxy_failed`, for which the persona is set aside and the pool
/// told.
#[tokio::test]
async fn a_route_the_database_does_not_say_is_not_held_against_the_proxy() {
    let mut lab = Lab::start(1, 149, FAST).await;
    serve(&lab, "/start", page("The shop")).await;
    // Reads of one proxy are counted. The third, the forwarder's, is refused.
    sqlx::raw_sql(
        "CREATE SEQUENCE asked;
         ALTER TABLE proxies RENAME TO proxies_kept;
         CREATE FUNCTION proxies_read() RETURNS SETOF proxies_kept LANGUAGE plpgsql AS $$
         BEGIN
             IF current_query() LIKE '%FROM proxies WHERE id = $1' AND nextval('asked') = 3 THEN
                 RAISE EXCEPTION 'not now' USING ERRCODE = '57P03';
             END IF;
             RETURN QUERY SELECT * FROM proxies_kept;
         END $$;
         CREATE VIEW proxies AS SELECT * FROM proxies_read();",
    )
    .execute(lab.db.store.pool())
    .await
    .unwrap();

    let report = lab.pipeline.fetch(http("/start")).await.unwrap();

    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    let reasons: Vec<_> = report
        .attempts
        .iter()
        .map(|attempt| attempt.reason.as_deref())
        .collect();
    assert_eq!(reasons, [Some("store_unavailable"), None]);
    assert_eq!(
        lab.pool.last_traffic_failure(lab.personas[0].proxy_id),
        None
    );
    assert_eq!(lab.site.received_requests().await.unwrap().len(), 1);
    let facts = lab.backend.facts(SITE).await.unwrap();
    assert_eq!(facts.states[&lab.personas[0].id].requests_today, 1);
    lab.shut_down().await;
}

/// Level 0 of a site whose scout leaves by another proxy's address waits, as
/// it does where the site's own plain exit does. The forwarder refused its
/// connection, which read as a proxy that failed.
#[tokio::test]
async fn level_zero_waits_while_the_scout_leaves_by_another_proxys_address() {
    let mut lab = Lab::start(2, 149, FAST).await;
    serve(&lab, "/start", page("The shop")).await;
    let plain = || at(Level::Plain, "/start");
    let read = lab.pipeline.fetch(plain()).await.unwrap();
    assert_eq!(read.outcome, Outcome::Ok, "{:?}", read.reason);
    let site = kage_crawl::site::of_host(SITE);
    let scout = persona_of(&lab, lab.backend.scout(&site).await.unwrap().unwrap());
    sqlx::query("UPDATE proxies SET last_health = last_health || $1 WHERE id = $2")
        .bind(json!({ "exit_shared_with": ProxyId::new() }))
        .bind(scout.proxy_id.as_uuid())
        .execute(lab.db.store.pool())
        .await
        .unwrap();

    let waits = lab.pipeline.fetch(plain()).await.unwrap();

    assert_eq!(waits.reason.as_deref(), Some("plain_exit_unavailable"));
    assert_eq!(waits.attempts, []);
    assert_eq!(lab.received("/start").await.len(), 1);
    lab.shut_down().await;
}

/// Lists a plain exit of the pool's own that reaches the site. It is not
/// probed yet.
async fn listed_exit(lab: &Lab) -> (TestProxy, ProxyId) {
    let exit = TestProxy::start().await;
    exit.route(&format!("{SITE}:80"), *lab.site.address());
    let provider_ref = lab.provider.add("", &exit);
    lab.pool.reconcile().await.unwrap();
    let live = lab.pool.live().await.unwrap();
    let row = live.iter().find(|row| row.provider_ref == provider_ref);
    (exit, row.unwrap().id)
}

/// On the real store and pool: a plain exit of the pool's own is waited for
/// whatever keeps it from carrying traffic, from the sync that lists it on,
/// and a site that has no exit yet never leaves by its scout meanwhile.
#[tokio::test]
async fn level_zero_waits_for_a_listed_plain_exit_in_every_state() {
    let mut lab = Lab::start(2, 149, FAST).await;
    serve(&lab, "/plain", page("The shop")).await;
    let (exit, listed) = listed_exit(&lab).await;
    let site = kage_crawl::site::of_host(SITE);

    let shared = json!({
     "checked_at": lab.now(), "reachable": true, "exit_shared_with": ProxyId::new()
    });
    for (state, health) in [
        ("new", None),
        ("backoff", None),
        ("replacing", None),
        ("degraded", Some(shared)),
    ] {
        sqlx::query("UPDATE proxies SET state = $1, last_health = $2 WHERE id = $3")
            .bind(state)
            .bind(health)
            .bind(listed.as_uuid())
            .execute(lab.db.store.pool())
            .await
            .unwrap();
        let waits = lab.pipeline.fetch(at(Level::Plain, "/plain")).await;
        let waits = waits.unwrap();
        let reason = waits.reason.as_deref();
        assert_eq!(reason, Some("plain_exit_unavailable"), "{state}");
        assert!(waits.retry_at.is_some(), "{state}");
        assert_eq!(waits.attempts, [], "{state}");
        assert_eq!(lab.backend.scout(&site).await.unwrap(), None, "{state}");
    }
    assert_eq!(lab.received("/plain").await.len(), 0);

    lab.probe_ok(listed, 77).await;
    let read = lab
        .pipeline
        .fetch(at(Level::Plain, "/plain"))
        .await
        .unwrap();
    assert_eq!(read.outcome, Outcome::Ok, "{:?}", read.reason);
    assert_eq!(exit.plain().len(), 1);
    lab.shut_down().await;
}

/// What a former provider left stays the pool's until it is retired: a site
/// waits for it as for any, so that a list that comes back changes no site's
/// address. Once it is retired sites leave by their scouts.
#[tokio::test]
async fn a_former_providers_plain_exit_is_waited_for_until_it_is_retired() {
    let mut lab = Lab::start(2, 149, FAST).await;
    serve(&lab, "/plain", page("The shop")).await;
    let (exit, listed) = listed_exit(&lab).await;
    let becomes = async |change: &'static str| {
        sqlx::query(change)
            .bind(listed.as_uuid())
            .execute(lab.db.store.pool())
            .await
            .unwrap();
        lab.pipeline
            .fetch(at(Level::Plain, "/plain"))
            .await
            .unwrap()
    };

    let waits =
        becomes("UPDATE proxies SET provider = 'list_url', state = 'backoff' WHERE id = $1").await;
    assert_eq!(waits.reason.as_deref(), Some("plain_exit_unavailable"));
    assert_eq!(lab.received("/plain").await.len(), 0);

    let read = becomes("UPDATE proxies SET state = 'retired' WHERE id = $1").await;
    assert_eq!(read.outcome, Outcome::Ok, "{:?}", read.reason);
    assert!(exit.plain().is_empty());
    let site = kage_crawl::site::of_host(SITE);
    assert!(lab.backend.scout(&site).await.unwrap().is_some());
    lab.shut_down().await;
}

/// A redirect at level 0 to a site that has no exit yet, while none is
/// usable: the hop is not asked for, and nobody becomes that site's scout.
#[tokio::test]
async fn a_hop_waits_for_a_plain_exit_and_leaves_by_no_scout() {
    const OTHER: &str = "shop.other.test";
    let mut lab = Lab::start(2, 149, FAST).await;
    let away = ResponseTemplate::new(302)
        .insert_header("location", format!("http://{OTHER}/land"))
        .set_delay(Duration::from_secs(2));
    serve(&lab, "/leave", away).await;
    for proxy in &lab.proxies {
        proxy.route(&format!("{OTHER}:80"), *lab.site.address());
    }
    let (exit, listed) = listed_exit(&lab).await;
    lab.probe_ok(listed, 77).await;
    let order = FetchOrder {
        max_retries: Some(0),
        ..at(Level::Plain, "/leave")
    };

    // The exit goes down while the first site takes its time to answer.
    let goes_down = async {
        while exit.plain().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        sqlx::query("UPDATE proxies SET state = 'backoff' WHERE id = $1")
            .bind(listed.as_uuid())
            .execute(lab.db.store.pool())
            .await
            .unwrap();
    };
    let (report, ()) = tokio::join!(lab.pipeline.fetch(order), goes_down);
    let report = report.unwrap();

    assert_eq!(report.reason.as_deref(), Some("hop_exit_unavailable"));
    assert_eq!(exit.plain().len(), 1);
    assert_eq!(lab.received("/land").await.len(), 0);
    let other = kage_crawl::site::of_host(OTHER);
    assert_eq!(lab.backend.scout(&other).await.unwrap(), None);
    lab.shut_down().await;
}
