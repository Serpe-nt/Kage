//! Where a request's redirects lead (spec §14, F53): the `robots.txt` of
//! the site a redirect leads to is kept to as the file of the address
//! that was asked for is. Kage's own clients (levels 0 and 1) are run for
//! real against two sites and stopped before the hop; a browser is
//! scripted, follows by itself, and is judged after the fact.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

mod common;
#[path = "common/counted.rs"]
mod counted;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use common::lab::{Lab, SITE, article};
use common::{
    Seen, World, blocked, file, id, network, page_with, persona, server_error, timed_out,
};
use kage_browser::contract::FlowAction;
use kage_core::domain::{Level, Render};
use kage_core::ids::RequestId;
use kage_core::outcome::Outcome;
use kage_core::schedule::planner::Refusal;
use kage_core::schedule::politeness::Courtesy;
use kage_core::schedule::queue::Priority;
use kage_core::urlnorm::NormalizeOptions;
use kage_crawl::scope::{DenyRules, Scope, ScopeRequest};
use kage_scheduler::{
    Arrival, AttemptOutput, Backend, FetchOrder, FetchReport, FlowPlan, FlowRun, JobFetch,
    ROBOTS_UNAVAILABLE, RobotsWish, SESSION_PERSONA_CONFLICT,
};
use serde_json::{Value, json};
use tokio::sync::watch;
use url::Url;
use wiremock::matchers::path;
use wiremock::{Mock, MockServer, ResponseTemplate};

/// The site the redirects lead to, whose file is enforced, and what
/// [`SITE`] does with its own: nothing.
const OTHER: &str = "shop.other.test";
const ENFORCED: &str = "defaults: { pacing: fast, active_hours: ignore }\n\
                        domains:\n  shop.other.test: { robots: enforce }\n";
const REPORTED: &str = "defaults: { pacing: fast, active_hours: ignore }\n\
                        domains:\n  shop.other.test: { robots: report }\n";

/// The three policies a browser's redirect is judged under.
const SITES: &str = "defaults: { pacing: fast, active_hours: ignore }\n\
                     domains:\n  enforced.example: { robots: enforce }\n  \
                     reported.example: { robots: report }\n";

const RULES: &str = "User-agent: *\nDisallow: /private\n";

fn get(level: Level, url: &str) -> FetchOrder {
    FetchOrder {
        level,
        ..FetchOrder::get(Url::parse(url).unwrap(), Priority::Sync)
    }
}

/// A crawl's `deny` with one pattern.
fn denying(pattern: &str) -> Arc<DenyRules> {
    let request = ScopeRequest {
        deny: vec![pattern.to_owned()],
        ..ScopeRequest::default()
    };
    let scope = Scope::new(&request, &[]).unwrap();
    Arc::new(scope.deny_rules(&NormalizeOptions::default()).unwrap())
}

/// What the result says of `robots.txt`, as it is stored: the verdict and
/// the address it is about.
fn robots(report: &FetchReport) -> Value {
    serde_json::to_value(&report.robots).unwrap()
}

/// The second site of a lab, behind every proxy, with [`RULES`].
async fn other_site(lab: &Lab) -> MockServer {
    let other = MockServer::start().await;
    for proxy in &lab.proxies {
        proxy.route(&format!("{OTHER}:80"), *other.address());
    }
    for (at, response) in [
        (
            "/robots.txt",
            ResponseTemplate::new(200).set_body_raw(RULES, "text/plain"),
        ),
        (
            "/private/ledger",
            ResponseTemplate::new(200).set_body_raw(article("Private"), "text/html"),
        ),
        (
            "/open",
            ResponseTemplate::new(200).set_body_raw(article("Open"), "text/html"),
        ),
    ] {
        Mock::given(path(at))
            .respond_with(response)
            .mount(&other)
            .await;
    }
    let shown = json!({
        "status": 200,
        "dom_html": format!("<html><head></head><body><pre>{RULES}</pre></body></html>"),
        "raw_body": {
            "data": RULES, "encoding": "utf8", "bytes": RULES.len(), "truncated": false,
        },
    });
    let file = format!("http://{OTHER}/robots.txt");
    lab.chromium.with(|state| state.pages.insert(file, shown));
    for (at, to) in [("/to-private", "/private/ledger"), ("/to-open", "/open")] {
        Mock::given(path(at))
            .respond_with(
                ResponseTemplate::new(302).insert_header("location", format!("http://{OTHER}{to}")),
            )
            .mount(&lab.site)
            .await;
    }
    other
}

/// How often the second site was asked for its file: by a plain client, or
/// by a scout in its browser, which the lab's sidecar answers.
async fn files(lab: &Lab, other: &MockServer) -> usize {
    let at = format!("http://{OTHER}/robots.txt");
    let typed = lab.chromium.with(|state| {
        state
            .navigated
            .iter()
            .filter(|one| one["url"] == at)
            .count()
    });
    typed + count(other, "/robots.txt").await
}

/// How often a site was asked for `at`.
async fn count(site: &MockServer, at: &str) -> usize {
    site.received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|request| request.url.path() == at)
        .count()
}

#[tokio::test]
async fn kages_own_clients_stop_before_a_hop_an_enforced_file_disallows() {
    for level in [Level::Plain, Level::Emulated] {
        let mut lab = Lab::start(3, 149, ENFORCED).await;
        let other = other_site(&lab).await;

        let denied = lab
            .pipeline
            .fetch(get(level, &format!("http://{SITE}/to-private")))
            .await
            .unwrap();
        assert_eq!(
            count(&other, "/private/ledger").await,
            0,
            "{level:?}: a page the site's enforced robots.txt disallows was asked for"
        );
        assert_eq!(denied.outcome, Outcome::RobotsDenied, "{level:?}");
        assert_eq!(denied.reason, None, "{level:?}");
        assert_eq!(
            robots(&denied),
            json!({
                "fetched": true,
                "allowed": false,
                "matched_rule": "Disallow: /private",
                "crawl_delay": null,
                "url": format!("http://{OTHER}/private/ledger"),
            }),
            "{level:?}"
        );
        // The result names the address that was not read, and how the
        // request came to it. The site was asked for that one redirect.
        let last = denied.last.as_ref().unwrap();
        assert_eq!(
            last.final_url,
            Some(format!("http://{OTHER}/private/ledger"))
        );
        assert_eq!(last.redirects, [format!("http://{SITE}/to-private")]);
        assert_eq!(count(&lab.site, "/to-private").await, 1, "{level:?}");

        // Known by now: the hop is refused or asked for at once.
        let read = lab
            .pipeline
            .fetch(get(level, &format!("http://{SITE}/to-open")))
            .await
            .unwrap();
        assert_eq!(read.outcome, Outcome::Ok, "{level:?}: {:?}", read.reason);
        assert_eq!(read.attempts.len(), 1, "{level:?}");
        assert_eq!(count(&other, "/open").await, 1, "{level:?}");
        assert_eq!(files(&lab, &other).await, 1, "{level:?}");
        lab.shut_down().await;
    }
}

#[tokio::test]
async fn a_hop_to_a_site_whose_file_nobody_had_is_asked_for_once_the_file_is_known() {
    for level in [Level::Plain, Level::Emulated] {
        let mut lab = Lab::start(3, 149, ENFORCED).await;
        let other = other_site(&lab).await;

        // Not even a retry is allowed: the second attempt is none.
        let order = FetchOrder {
            max_retries: Some(0),
            ..get(level, &format!("http://{SITE}/to-open"))
        };
        let read = lab.pipeline.fetch(order).await.unwrap();
        assert_eq!(read.outcome, Outcome::Ok, "{level:?}: {:?}", read.reason);
        let attempts: Vec<_> = read
            .attempts
            .iter()
            .map(|attempt| (attempt.outcome, attempt.reason.as_deref()))
            .collect();
        assert_eq!(
            attempts,
            [
                (Outcome::RobotsDenied, Some(ROBOTS_UNAVAILABLE)),
                (Outcome::Ok, None),
            ],
            "{level:?}"
        );
        // The file was asked for, and the page once.
        assert_eq!(files(&lab, &other).await, 1, "{level:?}");
        assert_eq!(count(&other, "/open").await, 1, "{level:?}");
        assert_eq!(count(&lab.site, "/to-open").await, 2, "{level:?}");
        // Whoever had the file of the other site reads none of its pages.
        if level == Level::Emulated {
            let site = kage_crawl::site::of_host(OTHER);
            let scout = lab.backend.scout(&site).await.unwrap();
            assert!(scout.is_some());
            assert!(read.attempts.iter().all(|one| one.persona_id != scout));
        }
        lab.shut_down().await;
    }
}

#[tokio::test]
async fn a_post_that_was_stopped_at_a_hop_is_not_sent_twice() {
    let mut lab = Lab::start(3, 149, ENFORCED).await;
    let other = other_site(&lab).await;
    let order = FetchOrder {
        method: http::Method::POST,
        body: Some("a=1".into()),
        ..get(Level::Plain, &format!("http://{SITE}/to-open"))
    };
    let stopped = lab.pipeline.fetch(order).await.unwrap();
    assert_eq!(stopped.outcome, Outcome::RobotsDenied);
    assert_eq!(stopped.reason.as_deref(), Some(ROBOTS_UNAVAILABLE));
    assert_eq!(count(&lab.site, "/to-open").await, 1);
    assert_eq!(count(&other, "/open").await, 0);
    lab.shut_down().await;
}

#[tokio::test]
async fn where_the_file_is_reported_kages_own_clients_follow_and_say_so() {
    let mut lab = Lab::start(3, 149, REPORTED).await;
    let other = other_site(&lab).await;
    let fetch = || {
        lab.pipeline
            .fetch(get(Level::Plain, &format!("http://{SITE}/to-private")))
    };
    let first = fetch().await.unwrap();
    assert_eq!(first.outcome, Outcome::Ok, "{:?}", first.reason);
    // The file is asked for after the fetch, for the next one.
    for _ in 0..100 {
        if count(&other, "/robots.txt").await == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let second = fetch().await.unwrap();
    assert_eq!(second.outcome, Outcome::Ok, "{:?}", second.reason);
    assert_eq!(second.attempts.len(), 1);
    assert_eq!(robots(&second)["allowed"], false);
    assert_eq!(
        robots(&second)["url"],
        format!("http://{OTHER}/private/ledger")
    );
    assert_eq!(count(&other, "/private/ledger").await, 2);
    lab.shut_down().await;
}

/// A page a browser reached from `from` over a redirect to `to`.
fn led(from: &str, to: &str) -> AttemptOutput {
    page_with(
        from,
        &json!({
            "final_url": to,
            "redirects": [{ "url": from, "status": 302, "location": to }],
            "dom_html": "<html><body><h1>The ledger</h1></body></html>",
        }),
    )
}

/// Every `robots.txt` is answered with [`RULES`].
fn rules(world: &World) {
    world
        .script
        .when(|job| (job.url.path() == "/robots.txt").then(|| file(job.url.as_str(), 200, RULES)));
}

/// The addresses asked for so far that are no `robots.txt`.
fn pages(world: &World) -> Vec<String> {
    let mut urls = world.script.urls();
    urls.retain(|url| !url.ends_with("/robots.txt"));
    urls
}

const START: &str = "https://free.example/start";
const PRIVATE: &str = "https://enforced.example/private/ledger";

#[tokio::test(start_paused = true)]
async fn a_browsers_page_behind_a_disallowed_redirect_is_dropped() {
    let mut world = World::new(4, SITES);
    rules(&world);
    world.script.then(led(START, PRIVATE));

    let denied = world
        .pipeline
        .fetch(get(Level::Human, START))
        .await
        .unwrap();

    assert_eq!(
        denied.outcome,
        Outcome::RobotsDenied,
        "a page that the enforced robots.txt of its site disallows was handed on"
    );
    assert_eq!((denied.reason.as_deref(), denied.retry_at), (None, None));
    assert_eq!(robots(&denied)["allowed"], false);
    assert_eq!(robots(&denied)["matched_rule"], "Disallow: /private");
    assert_eq!(robots(&denied)["url"], PRIVATE);
    // Nothing of the page is kept, and nobody goes there again.
    let last = denied.last.as_ref().unwrap();
    let page = last.page.as_ref().unwrap();
    assert_eq!((last.status, &page.dom_html), (None, &None));
    assert_eq!(last.final_url.as_deref(), Some(PRIVATE));
    assert_eq!(last.redirects, [START]);
    assert_eq!(pages(&world), [START]);
    // The attempt keeps what the site answered.
    assert_eq!(denied.attempts.len(), 1);
    assert_eq!(denied.attempts[0].outcome, Outcome::Ok);
    let records = world.backend.records();
    let stored = records
        .iter()
        .find(|record| record.request_id == denied.request)
        .unwrap();
    assert_eq!(stored.outcome, Outcome::RobotsDenied);
    assert_eq!(stored.final_url.as_deref(), Some(PRIVATE));
    // Whoever was led to the site is not its scout.
    let scout = world.backend.scout_of("enforced.example");
    assert!(scout.is_some() && scout != denied.attempts[0].persona_id);
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn every_address_on_the_way_is_judged_and_not_only_the_last() {
    let mut world = World::new(4, SITES);
    rules(&world);
    // Over the disallowed address back to one that may be read.
    world.script.then(page_with(
        START,
        &json!({
            "final_url": "https://free.example/home",
            "redirects": [
                { "url": START, "status": 302, "location": PRIVATE },
                { "url": PRIVATE, "status": 302, "location": "https://free.example/home" },
            ],
        }),
    ));
    let denied = world.pipeline.fetch(get(Level::Fast, START)).await.unwrap();
    assert_eq!(denied.outcome, Outcome::RobotsDenied);
    assert_eq!(robots(&denied)["url"], PRIVATE);
    world.shut_down().await;
}

/// A page of the enforced site that a script wrote another address for.
const OPEN: &str = "https://enforced.example/open";

/// What a browser of contract 1.11.0 brings back: the page asked for at
/// `from`, the documents its tab asked for, and the address it showed.
fn shown(from: &str, documents: &[&str], at: &str, cut: bool) -> AttemptOutput {
    page_with(
        from,
        &json!({
            "final_url": at,
            "redirects": [],
            "documents": documents,
            "documents_truncated": cut,
            "dom_html": "<html><body><h1>The ledger</h1></body></html>",
        }),
    )
}

#[tokio::test(start_paused = true)]
async fn a_page_a_script_only_wrote_a_disallowed_address_for_is_kept() {
    let mut world = World::new(4, SITES);
    rules(&world);
    // `history.pushState` to a disallowed path asks the site for nothing.
    world.script.then(shown(OPEN, &[OPEN], PRIVATE, false));
    let read = world.pipeline.fetch(get(Level::Human, OPEN)).await.unwrap();
    assert_eq!(read.outcome, Outcome::Ok, "{:?}", read.reason);
    let last = read.last.as_ref().unwrap();
    assert_eq!(last.final_url.as_deref(), Some(PRIVATE));
    assert!(last.page.as_ref().unwrap().dom_html.is_some());
    assert_eq!(pages(&world), [OPEN]);
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_page_whose_sidecar_names_no_documents_or_not_all_is_judged_where_it_was_shown() {
    for over in [
        json!({ "final_url": PRIVATE, "redirects": [] }),
        json!({ "final_url": PRIVATE, "redirects": [], "documents": [] }),
        json!({
            "final_url": PRIVATE, "redirects": [], "documents": [OPEN],
            "documents_truncated": true,
        }),
    ] {
        let mut world = World::new(4, SITES);
        rules(&world);
        world.script.then(page_with(OPEN, &over));
        let denied = world.pipeline.fetch(get(Level::Human, OPEN)).await.unwrap();
        assert_eq!(denied.outcome, Outcome::RobotsDenied, "{over}");
        assert_eq!(robots(&denied)["url"], PRIVATE);
        world.shut_down().await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_list_that_was_cut_is_judged_for_what_it_names() {
    let mut world = World::new(4, SITES);
    rules(&world);
    let last = "https://enforced.example/last";
    world.script.then(shown(OPEN, &[OPEN, PRIVATE], last, true));
    let denied = world.pipeline.fetch(get(Level::Human, OPEN)).await.unwrap();
    assert_eq!(denied.outcome, Outcome::RobotsDenied);
    assert_eq!(robots(&denied)["url"], PRIVATE);
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn an_address_written_over_the_page_a_file_left_open_is_not_judged() {
    let mut world = World::new(4, SITES);
    rules(&world);
    // The tab was sent to a file of another site and stayed on its page,
    // which the sidecar names last.
    let file = "https://free.example/file.zip";
    world
        .script
        .then(shown(OPEN, &[OPEN, file, OPEN], PRIVATE, false));
    let read = world.pipeline.fetch(get(Level::Human, OPEN)).await.unwrap();
    assert_eq!(read.outcome, Outcome::Ok, "{:?}", read.reason);
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_fragment_makes_the_last_document_no_hop() {
    let mut world = World::new(4, SITES);
    rules(&world);
    let part = format!("{OPEN}#part");
    for documents in [json!([START, OPEN]), Value::Null] {
        world.script.then(page_with(
            START,
            &json!({
                "final_url": part,
                "redirects": [{ "url": START, "status": 302, "location": OPEN }],
                "documents": documents,
            }),
        ));
        let read = world
            .pipeline
            .fetch(get(Level::Human, START))
            .await
            .unwrap();
        assert_eq!(read.outcome, Outcome::Ok, "{:?}", read.reason);
        assert_eq!(read.attempts[0].redirects, [START]);
    }
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_redirect_that_only_the_redirects_name_is_judged_too() {
    let mut world = World::new(4, SITES);
    rules(&world);
    // Chrome hands the driver not every hop (F167): the debugger's are
    // judged though no document names them.
    world.script.then(page_with(
        START,
        &json!({
            "final_url": PRIVATE,
            "redirects": [{ "url": START, "status": 302, "location": PRIVATE }],
            "documents": [START],
            "documents_truncated": false,
        }),
    ));
    let denied = world
        .pipeline
        .fetch(get(Level::Human, START))
        .await
        .unwrap();
    assert_eq!(denied.outcome, Outcome::RobotsDenied);
    assert_eq!(robots(&denied)["url"], PRIVATE);
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn an_address_no_script_could_have_written_is_judged_though_no_document_names_it() {
    // `history.pushState` never leaves its document's origin; and a
    // redirect may name its target by its path alone.
    for (from, over) in [
        (
            START,
            json!({ "final_url": PRIVATE, "redirects": [], "documents": [START] }),
        ),
        (
            OPEN,
            json!({
                "final_url": PRIVATE,
                "redirects": [
                    { "url": OPEN, "status": 302, "location": "/private/ledger" },
                ],
                "documents": [OPEN],
            }),
        ),
    ] {
        let mut world = World::new(4, SITES);
        rules(&world);
        world.script.then(page_with(from, &over));
        let denied = world.pipeline.fetch(get(Level::Human, from)).await.unwrap();
        assert_eq!(denied.outcome, Outcome::RobotsDenied, "{over}");
        assert_eq!(robots(&denied)["url"], PRIVATE);
        world.shut_down().await;
    }
}

#[tokio::test(start_paused = true)]
async fn the_documents_of_a_flows_steps_are_no_redirects_of_its_page() {
    let mut world = World::new(4, SITES);
    rules(&world);
    let home = "https://free.example/home";
    let mut output = shown(START, &[START, PRIVATE, home], home, false);
    output.flow = Some(FlowRun {
        steps: Vec::new(),
        ok: true,
    });
    world.script.then(output);
    let goto = FlowAction::Goto {
        human: None,
        timeout_ms: None,
        url: START.to_owned(),
    };
    let run = world
        .pipeline
        .fetch(FetchOrder {
            flow: Some(FlowPlan {
                actions: vec![goto],
                typos: false,
            }),
            ..get(Level::Human, START)
        })
        .await
        .unwrap();
    // A flow reports, and is not refused for where it was led.
    assert_eq!(run.outcome, Outcome::Ok, "{:?}", run.reason);
    assert_eq!(run.attempts[0].redirects, [START]);
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_document_that_is_no_address_of_the_web_is_no_hop() {
    let mut world = World::new(4, SITES);
    rules(&world);
    let documents = [OPEN, "about:blank", "data:text/html,x", OPEN];
    world.script.then(shown(OPEN, &documents, OPEN, false));
    let read = world.pipeline.fetch(get(Level::Human, OPEN)).await.unwrap();
    assert_eq!(read.outcome, Outcome::Ok, "{:?}", read.reason);
    assert_eq!(read.attempts[0].redirects, Vec::<String>::new());
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_document_a_script_sent_the_tab_through_is_judged_though_it_left_it() {
    let mut world = World::new(4, SITES);
    rules(&world);
    // A script sent the tab to the disallowed page, and that page's own
    // script on: no redirect the browser was answered with names it.
    let home = "https://free.example/home";
    world
        .script
        .then(shown(START, &[START, PRIVATE, home], home, false));
    let denied = world
        .pipeline
        .fetch(get(Level::Human, START))
        .await
        .unwrap();
    assert_eq!(denied.outcome, Outcome::RobotsDenied);
    assert_eq!(robots(&denied)["url"], PRIVATE);
    let last = denied.last.as_ref().unwrap();
    assert_eq!(last.final_url.as_deref(), Some(PRIVATE));
    assert_eq!(last.redirects, [START]);
    assert_eq!(pages(&world), [START]);
    // Whoever went there read it, and is not its scout.
    let scout = world.backend.scout_of("enforced.example");
    assert!(scout.is_some() && scout != denied.attempts[0].persona_id);
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_job_taken_up_again_judges_the_last_document_a_script_wrote_over() {
    let mut world = World::new(4, SITES);
    rules_later(&world);
    // A script sent the tab to the disallowed page, whose own script wrote
    // an allowed address into the bar.
    let view = "https://enforced.example/view";
    world
        .script
        .then(shown(START, &[START, PRIVATE], view, false));
    let request = RequestId::new();
    let (_keep, stop) = watch::channel(false);
    let first = world
        .pipeline
        .fetch_for_job(request, get(Level::Human, START), None, stop.clone())
        .await
        .unwrap();
    let JobFetch::Deferred(deferred) = first else {
        panic!("the page did not wait: {first:?}");
    };
    let wait = (deferred.retry_at.unwrap() - world.now()).to_std().unwrap();
    tokio::time::sleep(wait + Duration::from_secs(1)).await;
    let mut earlier = world.backend.attempts();
    earlier.retain(|attempt| attempt.request_id == request);
    assert_eq!(earlier.last().unwrap().redirects, [START, PRIVATE]);
    let again = world
        .pipeline
        .fetch_for_job(request, get(Level::Human, START), Some(earlier), stop)
        .await
        .unwrap();
    let JobFetch::Finished(report) = again else {
        panic!("the page did not end: {again:?}");
    };
    assert_eq!(report.outcome, Outcome::RobotsDenied);
    assert_eq!(robots(&report)["url"], PRIVATE);
    assert_eq!(
        pages(&world),
        [START],
        "the site was asked again over a closed hop"
    );
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_browsers_page_behind_an_allowed_redirect_is_kept_as_it_came() {
    let mut world = World::new(4, SITES);
    rules(&world);
    let open = "https://enforced.example/open";
    world.script.then(led(START, open));
    let read = world
        .pipeline
        .fetch(get(Level::Human, START))
        .await
        .unwrap();
    assert_eq!(read.outcome, Outcome::Ok);
    // The address asked for is what the verdict is about, as ever.
    assert_eq!(robots(&read).get("url"), None);
    let last = read.last.as_ref().unwrap();
    assert_eq!(last.final_url.as_deref(), Some(open));
    assert!(last.page.as_ref().unwrap().dom_html.is_some());
    // The file was asked for once the page was there, and the page once.
    assert_eq!(
        world.script.urls(),
        [START, "https://enforced.example/robots.txt"]
    );
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn where_the_file_is_reported_a_redirected_page_is_kept_and_its_verdict_named() {
    let mut world = World::new(4, SITES);
    rules(&world);
    let private = "https://reported.example/private/a";
    world.script.then(led(START, private));
    let first = world
        .pipeline
        .fetch(get(Level::Human, START))
        .await
        .unwrap();
    assert_eq!(first.outcome, Outcome::Ok);
    assert_eq!(robots(&first).get("url"), None);

    // The scout follows, and the next result says what the file says.
    tokio::time::sleep(Duration::from_mins(2)).await;
    assert_eq!(
        world.script.urls(),
        [START, "https://reported.example/robots.txt"]
    );
    world.script.then(led(START, private));
    let second = world
        .pipeline
        .fetch(get(Level::Human, START))
        .await
        .unwrap();
    assert_eq!(second.outcome, Outcome::Ok);
    assert_eq!(robots(&second)["allowed"], false);
    assert_eq!(robots(&second)["url"], private);
    assert!(
        second
            .last
            .unwrap()
            .page
            .is_some_and(|page| page.dom_html.is_some())
    );

    // An attempt that was led there and failed says nothing of the one
    // that was not.
    let mut failed = led(START, private);
    failed.classification = timed_out().classification;
    world.script.then(failed);
    world.script.then(page_with(START, &json!({})));
    let third = world
        .pipeline
        .fetch(get(Level::Human, START))
        .await
        .unwrap();
    assert_eq!((third.outcome, third.attempts.len()), (Outcome::Ok, 2));
    assert_eq!(robots(&third).get("url"), None);
    assert_eq!(robots(&third)["allowed"], true);
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_request_that_wants_the_file_kept_to_is_refused_where_a_redirects_site_ignores_it() {
    let mut world = World::new(4, SITES);
    rules(&world);
    world.script.then(led(
        "https://enforced.example/out",
        "https://free.example/landing",
    ));
    let order = FetchOrder {
        robots: RobotsWish::Enforce,
        ..get(Level::Human, "https://enforced.example/out")
    };
    let refused = world.pipeline.fetch(order).await.unwrap();
    assert_eq!(refused.outcome, Outcome::RobotsDenied);
    assert_eq!(refused.reason.as_deref(), Some("robots_ignored"));
    world.shut_down().await;
}

/// The other way round: a wish for less care than the site a redirect leads
/// to enforces is refused as a request for that address is, at every level.
#[tokio::test(start_paused = true)]
async fn a_request_that_wants_less_care_is_refused_where_a_redirects_site_enforces_its_file() {
    let mut world = World::new(4, SITES);
    rules(&world);
    for wish in [RobotsWish::Ignore, RobotsWish::Report] {
        world
            .script
            .then(led(START, "https://enforced.example/open"));
        let order = FetchOrder {
            robots: wish,
            ..get(Level::Human, START)
        };
        let refused = world.pipeline.fetch(order).await.unwrap();
        assert_eq!(refused.outcome, Outcome::RobotsDenied, "{wish:?}");
        assert_eq!(refused.reason.as_deref(), Some("robots_enforced"));
        let page = refused.last.as_ref().unwrap().page.as_ref().unwrap();
        assert_eq!(page.dom_html, None);
    }
    world.shut_down().await;
}

#[tokio::test]
async fn kages_own_clients_stop_where_the_request_wants_less_care_than_the_hops_site() {
    for level in [Level::Plain, Level::Emulated] {
        let mut lab = Lab::start(3, 149, ENFORCED).await;
        let other = other_site(&lab).await;
        let order = FetchOrder {
            robots: RobotsWish::Ignore,
            ..get(level, &format!("http://{SITE}/to-open"))
        };
        let refused = lab.pipeline.fetch(order).await.unwrap();
        assert_eq!(refused.outcome, Outcome::RobotsDenied, "{level:?}");
        assert_eq!(refused.reason.as_deref(), Some("robots_enforced"));
        assert_eq!(refused.attempts.len(), 1, "{level:?}");
        assert_eq!(count(&other, "/open").await, 0, "{level:?}");
        lab.shut_down().await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_jobs_page_waits_for_the_file_of_where_it_was_led_and_is_not_read_again_for_nothing() {
    let mut world = World::new(4, SITES);
    // The site cannot give its file at first.
    let failed = AtomicBool::new(false);
    world.script.when(move |job| {
        (job.url.path() == "/robots.txt").then(|| {
            if failed.swap(true, Ordering::SeqCst) {
                file(job.url.as_str(), 200, RULES)
            } else {
                server_error(503)
            }
        })
    });
    world.script.then(led(START, PRIVATE));
    let id = RequestId::new();
    let (_keep, stop) = watch::channel(false);
    let waiting = world
        .pipeline
        .fetch_for_job(id, get(Level::Human, START), None, stop.clone())
        .await
        .unwrap();
    let JobFetch::Deferred(deferred) = waiting else {
        panic!("the page did not wait: {waiting:?}");
    };
    assert_eq!(deferred.reason, Refusal::RobotsUnavailable);
    let retry_at = deferred.retry_at.unwrap();
    // Nothing is concluded while nobody knows.
    assert!(
        !world
            .backend
            .records()
            .iter()
            .any(|record| record.request_id == id)
    );

    let wait = (retry_at - world.now()).to_std().unwrap();
    tokio::time::sleep(wait + Duration::from_secs(1)).await;
    let mut earlier = world.backend.attempts();
    earlier.retain(|attempt| attempt.request_id == id);
    assert_eq!(earlier.len(), 1);
    let again = world
        .pipeline
        .fetch_for_job(id, get(Level::Human, START), Some(earlier), stop)
        .await
        .unwrap();
    let JobFetch::Finished(report) = again else {
        panic!("the page did not end: {again:?}");
    };
    assert_eq!(report.outcome, Outcome::RobotsDenied);
    assert_eq!(robots(&report)["url"], PRIVATE);
    // The page was asked for once: the file was looked at first.
    assert_eq!(pages(&world), [START]);
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_caller_that_waits_is_told_that_the_file_of_where_it_was_led_cannot_be_had() {
    let mut world = World::new(4, SITES);
    world
        .script
        .when(|job| (job.url.path() == "/robots.txt").then(|| blocked(Outcome::Forbidden, 1.0)));
    let open = "https://enforced.example/open";
    world.script.then(led(START, open));
    let refused = world
        .pipeline
        .fetch(get(Level::Human, START))
        .await
        .unwrap();
    assert_eq!(refused.outcome, Outcome::RobotsDenied);
    assert_eq!(refused.reason.as_deref(), Some(ROBOTS_UNAVAILABLE));
    assert!(refused.retry_at.is_some());
    // Never `allowed` beside the refusal, and the address it is about.
    assert_eq!(robots(&refused)["fetched"], false);
    assert_eq!(robots(&refused)["allowed"], false);
    assert_eq!(robots(&refused)["url"], open);
    assert!(refused.last.unwrap().page.unwrap().dom_html.is_none());
    assert_eq!(pages(&world), [START]);
    world.shut_down().await;
}

/// A site beside [`OPEN`]'s whose page never answered, or was a file.
const SILENT: &str = "https://silent.example/private/ledger";
const SILENTS: &str = "defaults: { pacing: fast, active_hours: ignore }\n\
                       domains:\n  enforced.example: { robots: enforce }\n  \
                       silent.example: { robots: enforce }\n";

/// [`OPEN`], whose script sent the tab to [`SILENT`], which had not answered
/// when the page was read; or had, with a file the browser saved.
fn sent_on(saved: bool) -> AttemptOutput {
    page_with(
        OPEN,
        &json!({
            "documents": [OPEN, SILENT, OPEN],
            "final_url": OPEN,
            "unanswered_url": SILENT,
            "documents_unanswered": if saved { vec![] } else { vec![1] },
        }),
    )
}

/// The file of [`OPEN`]'s site, and `silent` for the one of [`SILENT`]'s.
fn files_of(world: &World, silent: impl Fn(&str) -> AttemptOutput + Send + 'static) {
    world.script.when(move |job| {
        let url = job.url.as_str();
        (job.url.path() == "/robots.txt").then(|| match job.url.host_str() {
            Some("silent.example") => silent(url),
            _ => file(url, 200, RULES),
        })
    });
}

/// How often the file of [`SILENT`]'s site was asked for.
fn asked_of_silent(world: &World) -> usize {
    let mut urls = world.script.urls();
    urls.retain(|url| url == "https://silent.example/robots.txt");
    urls.len()
}

#[tokio::test(start_paused = true)]
async fn a_document_that_never_answered_asks_for_no_file_and_books_no_page() {
    let mut world = World::new(2, SILENTS);
    let now = world.now();
    files_of(&world, |url| file(url, 200, RULES));
    // One persona has the file of the page's site; the other one, its only
    // reader, is the scout of the site the tab was sent to.
    world
        .backend
        .set_scout("enforced.example", id(1), now)
        .await
        .unwrap();
    world
        .backend
        .set_scout("silent.example", id(0), now)
        .await
        .unwrap();
    world.script.then(sent_on(false));
    let read = world.pipeline.fetch(get(Level::Human, OPEN)).await.unwrap();
    assert_eq!(read.outcome, Outcome::Ok, "{:?}", read.reason);
    assert_eq!(asked_of_silent(&world), 0);
    // It is no hop a job taken up again would ask about.
    assert_eq!(read.attempts[0].redirects, [OPEN; 0]);
    assert!(
        world
            .backend
            .domain_state(id(0), "silent.example")
            .is_none()
    );
    assert_eq!(world.backend.scout_of("silent.example"), Some(id(0)));

    // Nor where nothing of the page was read meanwhile, as in Chrome.
    world.script.then(page_with(
        OPEN,
        &json!({
            "documents": [OPEN, SILENT], "documents_truncated": false,
            "final_url": OPEN, "unanswered_url": SILENT, "documents_unanswered": [1],
        }),
    ));
    let read = world.pipeline.fetch(get(Level::Human, OPEN)).await.unwrap();
    assert_eq!(read.outcome, Outcome::Ok, "{:?}", read.reason);
    assert_eq!(asked_of_silent(&world), 0);
    assert_eq!(world.backend.scout_of("silent.example"), Some(id(0)));
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_document_that_never_answered_is_judged_by_a_file_that_is_held() {
    for (answer, outcome) in [
        (200, Outcome::RobotsDenied),
        // There is none, or it could not be had: that says nothing.
        (404, Outcome::Ok),
        (503, Outcome::Ok),
    ] {
        let mut world = World::new(4, SILENTS);
        files_of(&world, move |url| file(url, answer, RULES));
        // Asked for by a request of its own.
        let other = "https://silent.example/open";
        world
            .script
            .when(move |job| (job.url.as_str() == other).then(|| page_with(other, &json!({}))));
        world
            .pipeline
            .fetch(get(Level::Human, other))
            .await
            .unwrap();
        let asked = asked_of_silent(&world);
        assert!(asked > 0);

        world.script.then(sent_on(false));
        let read = world.pipeline.fetch(get(Level::Human, OPEN)).await.unwrap();
        assert_eq!(read.outcome, outcome, "{answer}: {:?}", read.reason);
        if outcome == Outcome::RobotsDenied {
            assert_eq!(robots(&read)["url"], SILENT);
        }
        assert_eq!(asked_of_silent(&world), asked, "{answer}");
        world.shut_down().await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_crawls_deny_speaks_of_a_document_that_never_answered() {
    let mut world = World::new(4, SILENTS);
    files_of(&world, |url| file(url, 200, RULES));
    world.script.then(sent_on(false));
    let denied = world
        .pipeline
        .fetch(FetchOrder {
            deny: Some(denying("^https://silent")),
            ..get(Level::Human, OPEN)
        })
        .await
        .unwrap();
    assert_eq!(denied.outcome, Outcome::ProviderError);
    assert_eq!(denied.reason.as_deref(), Some("redirect_denied"));
    assert_eq!(asked_of_silent(&world), 0);
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn the_policy_of_a_document_that_never_answered_refuses_nothing() {
    // The request wants the file kept to, and the other site's policy
    // ignores it: `robots_ignored`, had it answered.
    let policies = "defaults: { pacing: fast, active_hours: ignore }\n\
                    domains:\n  enforced.example: { robots: enforce }\n  \
                    silent.example: { robots: ignore }\n";
    for (saved, reason) in [(false, None), (true, Some("robots_ignored"))] {
        let mut world = World::new(4, policies);
        files_of(&world, |url| file(url, 200, RULES));
        world.script.then(sent_on(saved));
        let read = world
            .pipeline
            .fetch(FetchOrder {
                robots: RobotsWish::Enforce,
                ..get(Level::Human, OPEN)
            })
            .await
            .unwrap();
        assert_eq!(read.reason.as_deref(), reason, "saved: {saved}");
        world.shut_down().await;
    }
}

/// The roads to [`SILENT`] on which nothing said so but the documents or the
/// failure: broken off by the page that went on to another one, and a host
/// that refused the connection, where a script or a redirect led.
fn unsaid() -> [(&'static str, AttemptOutput); 3] {
    let on = "https://enforced.example/next";
    let refused = |over: Value| {
        let mut output = page_with(OPEN, &over);
        output.classification.outcome = Outcome::ProviderError;
        output.classification.retryable = false;
        output.reason = Some("connection_failed".to_owned());
        output.status = None;
        output
    };
    let error = json!({
        "code": "navigation_failed",
        "message": "net::ERR_CONNECTION_REFUSED",
        "net_error": "ERR_CONNECTION_REFUSED",
    });
    [
        (
            "broken off",
            page_with(
                OPEN,
                &json!({
                    "documents": [OPEN, SILENT, on], "documents_unanswered": [1],
                    "final_url": on,
                }),
            ),
        ),
        (
            "a script",
            refused(json!({
                "documents": [OPEN, SILENT], "documents_unanswered": [1],
                "final_url": SILENT, "status": null, "dom_html": null, "error": error,
            })),
        ),
        (
            "a redirect",
            // As a sidecar of before 1.11.0 says it: only the failure does.
            refused(json!({
                "documents": null, "documents_unanswered": null,
                "redirects": [{ "url": OPEN, "status": 302, "location": SILENT }],
                "final_url": SILENT, "status": null, "dom_html": null, "error": error,
            })),
        ),
    ]
}

#[tokio::test(start_paused = true)]
async fn an_address_broken_off_or_refused_asks_for_no_file_and_books_no_page() {
    for at in 0..unsaid().len() {
        let (how, output) = unsaid().into_iter().nth(at).unwrap();
        let expected = output.classification.outcome;
        let mut world = World::new(2, SILENTS);
        let now = world.now();
        // The file could be had, and would refuse it.
        files_of(&world, |url| file(url, 200, RULES));
        for (site, scout) in [("enforced.example", 1), ("silent.example", 0)] {
            world.backend.set_scout(site, id(scout), now).await.unwrap();
        }
        world.script.then(output);
        let read = world.pipeline.fetch(get(Level::Human, OPEN)).await.unwrap();
        assert_eq!(read.outcome, expected, "{how}: {:?}", read.reason);
        assert_eq!(asked_of_silent(&world), 0, "{how}");
        assert!(
            world
                .backend
                .domain_state(id(0), "silent.example")
                .is_none(),
            "{how}"
        );
        assert_eq!(
            world.backend.scout_of("silent.example"),
            Some(id(0)),
            "{how}"
        );
        world.shut_down().await;
    }
}

#[tokio::test(start_paused = true)]
async fn an_address_broken_off_or_refused_is_judged_by_deny_and_by_a_file_that_is_held() {
    for at in 0..unsaid().len() {
        let mut world = World::new(4, SILENTS);
        files_of(&world, |url| file(url, 200, RULES));
        let (how, output) = unsaid().into_iter().nth(at).unwrap();
        world.script.then(output);
        let denied = world
            .pipeline
            .fetch(FetchOrder {
                deny: Some(denying("^https://silent")),
                ..get(Level::Human, OPEN)
            })
            .await
            .unwrap();
        assert_eq!(denied.reason.as_deref(), Some("redirect_denied"), "{how}");
        assert_eq!(asked_of_silent(&world), 0, "{how}");

        let other = "https://silent.example/open";
        world
            .script
            .when(move |job| (job.url.as_str() == other).then(|| page_with(other, &json!({}))));
        world
            .pipeline
            .fetch(get(Level::Human, other))
            .await
            .unwrap();
        let asked = asked_of_silent(&world);
        let (_, output) = unsaid().into_iter().nth(at).unwrap();
        world.script.then(output);
        let denied = world.pipeline.fetch(get(Level::Human, OPEN)).await.unwrap();
        assert_eq!(denied.outcome, Outcome::RobotsDenied, "{how}");
        assert_eq!(robots(&denied)["url"], SILENT, "{how}");
        assert_eq!(asked_of_silent(&world), asked, "{how}");
        world.shut_down().await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_job_taken_up_again_asks_for_no_file_of_an_address_that_refused_its_last_attempt() {
    let mut world = World::new(4, SILENTS);
    files_of(&world, |url| file(url, 200, RULES));
    let request = RequestId::new();
    let (_keep, stop) = watch::channel(false);
    let (_, output) = unsaid().into_iter().nth(1).unwrap();
    world.script.then(output);
    world
        .pipeline
        .fetch_for_job(request, get(Level::Human, OPEN), None, stop.clone())
        .await
        .unwrap();
    let mut earlier = world.backend.attempts();
    earlier.retain(|attempt| attempt.request_id == request);
    earlier.truncate(1);
    assert_eq!(earlier[0].final_url.as_deref(), Some(SILENT));
    let again = world
        .pipeline
        .fetch_for_job(request, get(Level::Human, OPEN), Some(earlier), stop)
        .await
        .unwrap();
    let JobFetch::Finished(report) = again else {
        panic!("the page did not end: {again:?}");
    };
    assert_ne!(report.outcome, Outcome::RobotsDenied, "{:?}", report.reason);
    assert_eq!(asked_of_silent(&world), 0);
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_page_sent_again_is_typed_and_not_reached_by_the_open_pages_link() {
    let mut world = World::new(4, SITES);
    rules(&world);
    let order = || FetchOrder {
        arrival: Some(Arrival::Link {
            from: Url::parse(OPEN).unwrap(),
            max_backs: 3,
        }),
        tab: Some("crawl".to_owned()),
        ..get(Level::Human, START)
    };
    let arrivals = |world: &World| {
        let mut seen = world.script.seen();
        seen.retain(|seen| seen.job.url.as_str() == START);
        let typed = |seen: &Seen| seen.job.arrival == Some(Arrival::Typed);
        seen.iter().map(typed).collect::<Vec<_>>()
    };
    // A retry.
    world.script.then(timed_out());
    let request = RequestId::new();
    let (_keep, stop) = watch::channel(false);
    world
        .pipeline
        .fetch_for_job(request, order(), None, stop.clone())
        .await
        .unwrap();
    assert_eq!(arrivals(&world), [false, true]);
    // And the page of a job that is taken up again.
    let mut earlier = world.backend.attempts();
    earlier.retain(|attempt| attempt.request_id == request);
    earlier.truncate(1);
    let mut plain = earlier.clone();
    world
        .pipeline
        .fetch_for_job(request, order(), Some(earlier), stop.clone())
        .await
        .unwrap();
    assert_eq!(arrivals(&world), [false, true, true]);
    // An attempt of the http path left the tab where it was.
    plain[0].render = Render::Http;
    world
        .pipeline
        .fetch_for_job(request, order(), Some(plain), stop)
        .await
        .unwrap();
    assert_eq!(arrivals(&world), [false, true, true, false]);
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_document_that_was_a_file_did_answer_and_is_judged_and_booked_in_full() {
    let mut world = World::new(4, SILENTS);
    files_of(&world, |url| file(url, 200, RULES));
    world.script.then(sent_on(true));
    let denied = world.pipeline.fetch(get(Level::Human, OPEN)).await.unwrap();
    assert_eq!(denied.outcome, Outcome::RobotsDenied, "{:?}", denied.reason);
    assert_eq!(robots(&denied)["url"], SILENT);
    assert_eq!(asked_of_silent(&world), 1);
    let reader = denied.attempts[0].persona_id.unwrap();
    assert!(
        world
            .backend
            .domain_state(reader, "silent.example")
            .is_some()
    );
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_document_that_cannot_be_read_is_one_the_list_does_not_name() {
    // A whole list says that the address shown was only written there.
    for (documents, outcome) in [
        (json!([OPEN]), Outcome::Ok),
        (json!(["https://[no-address/", OPEN]), Outcome::RobotsDenied),
    ] {
        let mut world = World::new(4, SITES);
        rules(&world);
        world.script.then(page_with(
            OPEN,
            &json!({ "documents": documents, "final_url": PRIVATE }),
        ));
        let read = world.pipeline.fetch(get(Level::Human, OPEN)).await.unwrap();
        assert_eq!(read.outcome, outcome, "{documents}: {:?}", read.reason);
        world.shut_down().await;
    }
}

/// A page asked for over `http` that Chrome tried over https by itself.
const PLAIN: &str = "http://enforced.example/open";
const TWIN: &str = "https://enforced.example/open";

/// What Chrome brings back for [`PLAIN`]: `redirects` as pairs of an
/// address and where it pointed, and the address it ended on.
fn chrome(redirects: &[(&str, u16, &str)], at: &str) -> AttemptOutput {
    let redirects: Vec<Value> = redirects
        .iter()
        .map(|(url, status, to)| json!({ "url": url, "status": status, "location": to }))
        .collect();
    page_with(PLAIN, &json!({ "final_url": at, "redirects": redirects }))
}

/// Sites that have no https: their `robots.txt` is had over `http` alone.
fn no_https(world: &World) {
    world.script.when(|job| {
        (job.url.path() == "/robots.txt").then(|| match job.url.scheme() {
            "http" => file(job.url.as_str(), 200, RULES),
            _ => timed_out(),
        })
    });
}

#[tokio::test(start_paused = true)]
async fn chromes_own_try_of_https_asks_for_no_file_of_that_origin() {
    let other = "http://enforced.example/other";
    let private = "http://enforced.example/private/ledger";
    let own = (TWIN, 307, PLAIN);
    for (redirects, at, outcome) in [
        // Chrome tried https and came back by itself.
        (vec![own], PLAIN, Outcome::Ok),
        // And was sent on then, as the address says.
        (vec![own, (PLAIN, 302, other)], other, Outcome::Ok),
        (
            vec![own, (PLAIN, 302, private)],
            private,
            Outcome::RobotsDenied,
        ),
        // The site sent the tab to https, where it stayed.
        (vec![(PLAIN, 307, TWIN)], TWIN, Outcome::RobotsDenied),
        // A 307 to another path, or to another host.
        (vec![(TWIN, 307, other)], other, Outcome::RobotsDenied),
        (
            vec![(TWIN, 307, "http://www.enforced.example/open")],
            "http://www.enforced.example/open",
            Outcome::RobotsDenied,
        ),
        // Sent to https by the site, and back by its https origin.
        (vec![(PLAIN, 301, TWIN), own], PLAIN, Outcome::RobotsDenied),
        // Back by another status than Chrome's own.
        (vec![(TWIN, 302, PLAIN)], PLAIN, Outcome::RobotsDenied),
    ] {
        let mut world = World::new(4, SITES);
        no_https(&world);
        world.script.then(chrome(&redirects, at));
        let report = world
            .pipeline
            .fetch(get(Level::Human, PLAIN))
            .await
            .unwrap();
        assert_eq!(
            report.outcome, outcome,
            "{redirects:?}: {:?}",
            report.reason
        );
        world.shut_down().await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_crawls_deny_speaks_of_chromes_own_try_of_https() {
    for (pattern, outcome, reason) in [
        (
            "^https://enforced",
            Outcome::ProviderError,
            Some("redirect_denied"),
        ),
        ("^https://other", Outcome::Ok, None),
    ] {
        let mut world = World::new(4, SITES);
        no_https(&world);
        world.script.then(chrome(&[(TWIN, 307, PLAIN)], PLAIN));
        let report = world
            .pipeline
            .fetch(FetchOrder {
                deny: Some(denying(pattern)),
                ..get(Level::Human, PLAIN)
            })
            .await
            .unwrap();
        assert_eq!(report.outcome, outcome, "{pattern}: {:?}", report.reason);
        assert_eq!(report.reason.as_deref(), reason);
        world.shut_down().await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_job_taken_up_again_judges_chromes_own_try_of_https_as_its_first_attempt_did() {
    // The process went away after the attempt was stored: what it stored
    // names no address of https, and the next attempt judges the try.
    for (deny, outcome) in [
        (None, Outcome::Ok),
        (Some(denying("^https://enforced")), Outcome::ProviderError),
    ] {
        let mut world = World::new(4, SITES);
        no_https(&world);
        let other = "http://enforced.example/other";
        let way = [(TWIN, 307, PLAIN), (PLAIN, 302, other)];
        world.script.then(chrome(&way, other));
        let id = RequestId::new();
        let (_keep, stop) = watch::channel(false);
        let order = FetchOrder {
            deny,
            ..get(Level::Human, PLAIN)
        };
        let first = world
            .pipeline
            .fetch_for_job(id, order.clone(), None, stop.clone())
            .await
            .unwrap();
        let JobFetch::Finished(first) = first else {
            panic!("the page did not end: {first:?}");
        };
        assert_eq!(first.outcome, outcome, "{:?}", first.reason);
        let mut stored = world.backend.attempts();
        stored.retain(|attempt| attempt.request_id == id);
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].redirects, [PLAIN]);
        world.script.then(chrome(&way, other));
        let again = world
            .pipeline
            .fetch_for_job(id, order, Some(stored), stop)
            .await
            .unwrap();
        let JobFetch::Finished(again) = again else {
            panic!("the page did not end: {again:?}");
        };
        assert_eq!(again.outcome, outcome, "{:?}", again.reason);
        world.shut_down().await;
    }
}

#[tokio::test(start_paused = true)]
async fn the_documents_of_a_page_tell_chromes_own_try_of_https_too() {
    let other = "http://enforced.example/other";
    let private = "http://enforced.example/private/ledger";
    let deny = Some("^https://enforced");
    for (documents, at, deny, outcome) in [
        (json!([PLAIN]), PLAIN, None, Outcome::Ok),
        (json!([PLAIN, TWIN, PLAIN]), PLAIN, None, Outcome::Ok),
        (json!([PLAIN, other]), other, None, Outcome::Ok),
        (
            json!([PLAIN, TWIN, PLAIN, private]),
            private,
            None,
            Outcome::RobotsDenied,
        ),
        // The redirects tell the try where the documents do not.
        (json!([PLAIN]), PLAIN, deny, Outcome::ProviderError),
        (
            json!([PLAIN, TWIN, PLAIN]),
            PLAIN,
            deny,
            Outcome::ProviderError,
        ),
        (json!([PLAIN, other]), other, deny, Outcome::ProviderError),
    ] {
        let mut world = World::new(4, SITES);
        no_https(&world);
        let own = json!([{ "url": TWIN, "status": 307, "location": PLAIN }]);
        world.script.then(page_with(
            PLAIN,
            &json!({ "final_url": at, "documents": documents, "redirects": own }),
        ));
        let report = world
            .pipeline
            .fetch(FetchOrder {
                deny: deny.map(denying),
                ..get(Level::Human, PLAIN)
            })
            .await
            .unwrap();
        assert_eq!(report.outcome, outcome, "{documents}: {:?}", report.reason);
        world.shut_down().await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_request_whose_way_asks_for_the_files_of_several_sites_is_one_refusal_at_most() {
    // F67 and F53: the file of the page's own site cannot be had, then that
    // of the site it is led to. The request is one refusal, met before its
    // first attempt; one that was led there by an attempt is none.
    let counted = counted::Counted::default();
    let _recording = metrics::set_default_local_recorder(&counted);
    let refusals = || counted.all("kage_scheduler_refusals_total");
    let first = "https://enforced.example/start";
    let second = "https://second.example/page";
    let mut world = World::new(
        6,
        "defaults: { pacing: fast, active_hours: ignore }\n\
         domains:\n  enforced.example: { robots: enforce }\n  \
         second.example: { robots: enforce }\n",
    );
    let failed = AtomicBool::new(false);
    world.script.when(move |job| {
        (job.url.path() == "/robots.txt").then(|| {
            let own = job.url.host_str() == Some("enforced.example");
            if own && failed.swap(true, Ordering::SeqCst) {
                file(job.url.as_str(), 200, RULES)
            } else {
                server_error(503)
            }
        })
    });
    let id = RequestId::new();
    let (_keep, stop) = watch::channel(false);
    let mut earlier = None;
    for attempts in [0, 1] {
        world.script.then(led(first, second));
        let waiting = world
            .pipeline
            .fetch_for_job(id, get(Level::Human, first), earlier, stop.clone())
            .await
            .unwrap();
        let JobFetch::Deferred(deferred) = waiting else {
            panic!("the page did not wait: {waiting:?}");
        };
        assert_eq!(deferred.reason, Refusal::RobotsUnavailable);
        assert_eq!(pages(&world).len(), attempts);
        assert_eq!(
            counted.of("kage_scheduler_refusals_total{reason=\"robots_unavailable\"}"),
            1
        );
        assert_eq!(refusals(), 1);
        let wait = (deferred.retry_at.unwrap() - world.now()).to_std().unwrap();
        tokio::time::sleep(wait + Duration::from_secs(1)).await;
        let mut made = world.backend.attempts();
        made.retain(|attempt| attempt.request_id == id);
        earlier = Some(made);
    }
    // A caller that waits, led to the second site by its first attempt.
    let told = world
        .pipeline
        .fetch(get(Level::Human, first))
        .await
        .unwrap();
    assert_eq!(told.reason.as_deref(), Some(ROBOTS_UNAVAILABLE));
    assert_eq!(told.attempts.len(), 1);
    assert_eq!(refusals(), 1);
    world.shut_down().await;
}

/// The review of #124 (F53, D46)
///
/// The reason of an attempt whose client stopped at a redirect to a site
/// whose scout its persona is, spelled out.
const REDIRECT_SCOUT: &str = "redirect_scout";

/// A page of a site whose file nobody keeps to, beside [`START`]'s own.
const ELSEWHERE: &str = "https://other.example/page";
const LOOSE: &str = "defaults: { pacing: fast, active_hours: ignore }\n\
                     domains:\n  free.example: { robots: ignore }\n  \
                     other.example: { robots: ignore }\n";
const IGNORED: &str = "defaults: { pacing: fast, active_hours: ignore }\n\
                       domains:\n  shop.other.test: { robots: ignore }\n";

/// What Kage's own client (level 1) comes to that stopped at the redirect
/// from `from` to `to` for `reason`: the site answered, and nothing was
/// asked of `to`.
fn stopped(from: &str, to: &str, reason: &str) -> AttemptOutput {
    let mut output =
        AttemptOutput::failed(Outcome::RobotsDenied, reason, Courtesy::Answered).finally();
    output.final_url = Some(to.to_owned());
    output.redirects = vec![from.to_owned()];
    output.asked = vec![Url::parse(from).unwrap()];
    output
}

/// A page Kage's own client was turned away from after a redirect from
/// `from` to `to`.
fn turned_away_http(from: &str, to: &str) -> AttemptOutput {
    let mut output = blocked(Outcome::Forbidden, 1.0);
    output.final_url = Some(to.to_owned());
    output.redirects = vec![from.to_owned()];
    output
}

/// Every `robots.txt` cannot be had the first time it is asked for, and is
/// [`RULES`] from then on.
fn rules_later(world: &World) {
    let failed = AtomicBool::new(false);
    world.script.when(move |job| {
        (job.url.path() == "/robots.txt").then(|| {
            if failed.swap(true, Ordering::SeqCst) {
                file(job.url.as_str(), 200, RULES)
            } else {
                server_error(503)
            }
        })
    });
}

/// What a fetch of the lab came to, which ends within a minute.
async fn within(
    fetch: impl Future<Output = Result<FetchReport, kage_scheduler::SchedulerError>>,
) -> FetchReport {
    tokio::time::timeout(Duration::from_secs(60), fetch)
        .await
        .expect("the request never ended")
        .unwrap()
}

fn post(level: Level, url: &str) -> FetchOrder {
    FetchOrder {
        method: http::Method::POST,
        body: Some("a=1".into()),
        ..get(level, url)
    }
}

#[tokio::test(start_paused = true)]
async fn a_post_stopped_at_a_hop_whose_file_cannot_be_had_ends_and_is_never_deferred() {
    let mut world = World::new(4, SITES);
    rules_later(&world);
    world.script.then(stopped(
        START,
        "https://enforced.example/open",
        ROBOTS_UNAVAILABLE,
    ));
    let request = RequestId::new();
    let (_keep, stop) = watch::channel(false);
    let ran = world
        .pipeline
        .fetch_for_job(request, post(Level::Emulated, START), None, stop)
        .await
        .unwrap();
    let JobFetch::Finished(report) = ran else {
        panic!("the POST waited to be sent again: {ran:?}");
    };
    assert_eq!(report.outcome, Outcome::RobotsDenied);
    assert_eq!(report.reason.as_deref(), Some(ROBOTS_UNAVAILABLE));
    assert_eq!(pages(&world), [START]);
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_post_taken_up_again_after_it_stopped_at_a_hop_is_not_sent_again() {
    let mut world = World::new(4, SITES);
    rules_later(&world);
    // The process that sent it went away before it judged the hop: all
    // there is of it is what it stored.
    world.script.then(stopped(
        START,
        "https://enforced.example/open",
        ROBOTS_UNAVAILABLE,
    ));
    let request = RequestId::new();
    let (_keep, stop) = watch::channel(false);
    let first = world
        .pipeline
        .fetch_for_job(request, get(Level::Emulated, START), None, stop.clone())
        .await
        .unwrap();
    assert!(matches!(first, JobFetch::Deferred(_)), "{first:?}");
    tokio::time::sleep(Duration::from_mins(10)).await;
    let mut earlier = world.backend.attempts();
    earlier.retain(|attempt| attempt.request_id == request);
    let again = world
        .pipeline
        .fetch_for_job(request, post(Level::Emulated, START), Some(earlier), stop)
        .await
        .unwrap();
    let JobFetch::Finished(report) = again else {
        panic!("the POST did not end: {again:?}");
    };
    assert_eq!(report.outcome, Outcome::RobotsDenied);
    assert_eq!(report.reason.as_deref(), Some(ROBOTS_UNAVAILABLE));
    assert_eq!(pages(&world), [START], "the POST was sent again");
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_post_stopped_for_its_scout_is_not_sent_again_by_another_persona() {
    let mut world = World::new(3, LOOSE);
    world.script.then(stopped(START, ELSEWHERE, REDIRECT_SCOUT));
    let report = world
        .pipeline
        .fetch(post(Level::Emulated, START))
        .await
        .unwrap();
    assert_eq!(report.outcome, Outcome::ProviderError);
    assert_eq!(report.reason.as_deref(), Some(REDIRECT_SCOUT));
    assert_eq!(pages(&world), [START], "the POST was sent again");
    // A GET is made again.
    world.script.then(stopped(START, ELSEWHERE, REDIRECT_SCOUT));
    let read = world
        .pipeline
        .fetch(get(Level::Emulated, START))
        .await
        .unwrap();
    assert_eq!(read.outcome, Outcome::Ok, "{:?}", read.reason);
    assert_eq!(read.attempts.len(), 2);
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_post_taken_up_again_after_it_stopped_for_its_scout_is_not_sent_again() {
    let mut world = World::new(2, LOOSE);
    world.script.then(stopped(START, ELSEWHERE, REDIRECT_SCOUT));
    let request = RequestId::new();
    let (_keep, stop) = watch::channel(false);
    let first = world
        .pipeline
        .fetch_for_job(request, get(Level::Emulated, START), None, stop.clone())
        .await
        .unwrap();
    assert!(matches!(first, JobFetch::Finished(_)), "{first:?}");
    // What a process that went away after the first attempt stored.
    let mut earlier = world.backend.attempts();
    earlier.retain(|attempt| attempt.request_id == request);
    earlier.truncate(1);
    let asked = pages(&world).len();
    let again = world
        .pipeline
        .fetch_for_job(request, post(Level::Emulated, START), Some(earlier), stop)
        .await
        .unwrap();
    let JobFetch::Finished(report) = again else {
        panic!("the POST did not end: {again:?}");
    };
    assert_eq!(report.outcome, Outcome::ProviderError);
    assert_eq!(report.reason.as_deref(), Some(REDIRECT_SCOUT));
    assert_eq!(pages(&world).len(), asked, "the POST was sent again");
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_job_taken_up_again_judges_every_address_its_last_attempt_went_through() {
    let mut world = World::new(4, SITES);
    rules_later(&world);
    let home = "https://free.example/home";
    world.script.then(page_with(
        START,
        &json!({
            "final_url": home,
            "redirects": [
                { "url": START, "status": 302, "location": PRIVATE },
                { "url": PRIVATE, "status": 302, "location": home },
            ],
        }),
    ));
    let request = RequestId::new();
    let (_keep, stop) = watch::channel(false);
    let first = world
        .pipeline
        .fetch_for_job(request, get(Level::Human, START), None, stop.clone())
        .await
        .unwrap();
    let JobFetch::Deferred(deferred) = first else {
        panic!("the page did not wait: {first:?}");
    };
    let wait = (deferred.retry_at.unwrap() - world.now()).to_std().unwrap();
    tokio::time::sleep(wait + Duration::from_secs(1)).await;
    let mut earlier = world.backend.attempts();
    earlier.retain(|attempt| attempt.request_id == request);
    let again = world
        .pipeline
        .fetch_for_job(request, get(Level::Human, START), Some(earlier), stop)
        .await
        .unwrap();
    let JobFetch::Finished(report) = again else {
        panic!("the page did not end: {again:?}");
    };
    assert_eq!(report.outcome, Outcome::RobotsDenied);
    assert_eq!(robots(&report)["url"], PRIVATE);
    assert_eq!(
        pages(&world),
        [START],
        "the site was asked again over a closed hop"
    );
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn the_scout_of_a_site_a_redirect_led_to_makes_no_later_attempt_of_the_request() {
    for level in [Level::Emulated, Level::Human] {
        let mut world = World::new(1, LOOSE);
        let now = world.now();
        world
            .backend
            .set_scout("other.example", id(1), now)
            .await
            .unwrap();
        let backend = Arc::clone(&world.backend);
        world.script.then_with(move |_| {
            // The scout is ready only once the first attempt is under way.
            backend.put_persona(persona(1, true), true, network(1));
            if level == Level::Human {
                let mut turned = led(START, ELSEWHERE);
                turned.classification = blocked(Outcome::Forbidden, 1.0).classification;
                turned
            } else {
                turned_away_http(START, ELSEWHERE)
            }
        });
        let report = tokio::time::timeout(
            Duration::from_hours(1),
            world.pipeline.fetch(get(level, START)),
        )
        .await
        .expect("the request never ended")
        .unwrap();
        assert_eq!(report.attempts[0].persona_id, Some(id(0)), "{level:?}");
        assert!(
            world.script.personas().iter().all(|one| *one != id(1)),
            "{level:?}: the scout of the site a redirect led to made an attempt: {:?}",
            world.script.personas()
        );
        world.shut_down().await;
    }
}

/// F289: a page that stopped at a redirect to a site whose scout its
/// persona is, with nobody else ready, waits by itself: it is that page
/// alone that may not have the persona. The site's other pages may, and
/// the page never goes to it, however often it is taken up again. A page
/// that finds nobody without a stop of its own waits with its site.
#[tokio::test(start_paused = true)]
async fn a_page_that_stopped_for_its_scout_waits_by_itself() {
    let mut world = World::new(1, LOOSE);
    // Somebody else could have the page, but is not ready.
    world
        .backend
        .put_persona(persona(1, true), false, network(1));
    let now = world.now();
    world
        .backend
        .set_scout("other.example", id(0), now)
        .await
        .unwrap();
    let of_job = |url: &str| FetchOrder {
        priority: Priority::Job,
        ..get(Level::Emulated, url)
    };
    world.script.then(stopped(START, ELSEWHERE, REDIRECT_SCOUT));
    let (_keep, stop) = watch::channel(false);
    let request = RequestId::new();
    let mut earlier = None;
    for sent in 0..3 {
        let fetched = world
            .pipeline
            .fetch_for_job(request, of_job(START), earlier.take(), stop.clone())
            .await
            .unwrap();
        let JobFetch::Deferred(waiting) = fetched else {
            panic!("the page did not wait: {fetched:?}");
        };
        assert_eq!(waiting.reason, Refusal::NoPersona, "{sent}");
        assert!(waiting.alone, "{sent}: it holds its whole site");
        let mut stored = world.backend.attempts();
        stored.retain(|attempt| attempt.request_id == request);
        // It names who may not have it, for whoever takes it up again.
        assert_eq!(stored.len(), 1, "{sent}: the scout had the page again");
        assert_eq!(stored[0].persona_id, Some(id(0)));
        earlier = Some(stored);

        // The site's next page goes to the scout meanwhile.
        let next = format!("https://free.example/next/{sent}");
        let read = world
            .pipeline
            .fetch_for_job(RequestId::new(), of_job(&next), None, stop.clone())
            .await
            .unwrap();
        let JobFetch::Finished(read) = read else {
            panic!("the next page did not end: {read:?}");
        };
        assert_eq!(read.outcome, Outcome::Ok, "{:?}", read.reason);
        assert_eq!(read.attempts[0].persona_id, Some(id(0)));
    }
    // With no persona ready at all, a page that nothing keeps out waits
    // with its site.
    world
        .backend
        .put_persona(persona(0, true), false, network(0));
    let fetched = world
        .pipeline
        .fetch_for_job(
            RequestId::new(),
            of_job("https://free.example/last"),
            None,
            stop,
        )
        .await
        .unwrap();
    let JobFetch::Deferred(waiting) = fetched else {
        panic!("the last page did not wait: {fetched:?}");
    };
    assert_eq!(waiting.reason, Refusal::NoPersona);
    assert!(!waiting.alone);
    world.shut_down().await;
}

/// Review of F289: a page that stopped for its scout stays out of that
/// persona's hands however its later attempts end. The next one, another
/// persona's, came to nothing before any redirect and says nothing of where
/// the page leads; the worker that takes the page up again reads the first.
#[tokio::test(start_paused = true)]
async fn a_page_that_stopped_for_its_scout_is_never_the_scouts_again() {
    let mut world = World::new(1, LOOSE);
    // The third is never ready: the page has somebody left to wait for.
    for number in [1, 2] {
        world
            .backend
            .put_persona(persona(number, true), false, network(number));
    }
    let now = world.now();
    world
        .backend
        .set_scout("other.example", id(0), now)
        .await
        .unwrap();
    let order = || FetchOrder {
        priority: Priority::Job,
        max_retries: Some(5),
        ..get(Level::Emulated, START)
    };
    world.script.then(stopped(START, ELSEWHERE, REDIRECT_SCOUT));
    world.script.then(timed_out());
    let (_keep, stop) = watch::channel(false);
    let request = RequestId::new();
    let mut earlier = None;
    for tried in [&[id(0)][..], &[id(0), id(1)], &[id(0), id(1)]] {
        let fetched = world
            .pipeline
            .fetch_for_job(request, order(), earlier.take(), stop.clone())
            .await
            .unwrap();
        assert!(matches!(fetched, JobFetch::Deferred(_)), "{fetched:?}");
        let mut stored = world.backend.attempts();
        stored.retain(|attempt| attempt.request_id == request);
        let by: Vec<_> = stored.iter().filter_map(|one| one.persona_id).collect();
        assert_eq!(by, tried);
        earlier = Some(stored);
        // The second persona is ready from now on.
        world
            .backend
            .put_persona(persona(1, true), true, network(1));
    }
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_scout_a_browser_was_led_to_its_site_by_is_its_scout_no_more() {
    let mut world = World::new(1, LOOSE);
    let now = world.now();
    world
        .backend
        .set_scout("other.example", id(0), now)
        .await
        .unwrap();
    world.script.then(led(START, ELSEWHERE));
    let read = world
        .pipeline
        .fetch(get(Level::Human, START))
        .await
        .unwrap();
    assert_eq!(read.outcome, Outcome::Ok, "{:?}", read.reason);
    assert_eq!(world.backend.scout_of("other.example"), None);
    // It read a page of the site, which keeps it from scouting it.
    let state = world.backend.domain_state(id(0), "other.example").unwrap();
    assert!(state.last_request_at.is_some());
    world.shut_down().await;
}

#[tokio::test]
async fn kages_own_client_never_leads_a_persona_to_the_site_whose_scout_it_is() {
    let mut lab = Lab::start(3, 149, IGNORED).await;
    let other = other_site(&lab).await;
    let site = kage_crawl::site::of_host(OTHER);
    let scout = lab.personas[0].id;
    lab.backend
        .set_scout(&site, scout, chrono::Utc::now())
        .await
        .unwrap();
    let url = format!("http://{SITE}/to-open");
    let others: Vec<_> = lab.personas[1..].iter().map(|one| one.id).collect();
    // Only the scout may make the attempt: it stops at the redirect, and a
    // `POST` is not sent again by anybody.
    let posted = within(Box::pin(lab.pipeline.fetch(FetchOrder {
        exclude: others.clone(),
        ..post(Level::Emulated, &url)
    })))
    .await;
    assert_eq!(posted.outcome, Outcome::ProviderError);
    assert_eq!(posted.reason.as_deref(), Some(REDIRECT_SCOUT));
    assert_eq!(posted.attempts.len(), 1);
    assert_eq!(
        count(&lab.site, "/to-open").await,
        1,
        "the POST was sent again"
    );
    let alone = within(Box::pin(lab.pipeline.fetch(FetchOrder {
        exclude: others,
        ..get(Level::Emulated, &url)
    })))
    .await;
    assert_eq!(count(&other, "/open").await, 0, "the scout read its site");
    assert_eq!(alone.attempts[0].reason.as_deref(), Some(REDIRECT_SCOUT));
    // Nobody else may make it.
    assert_eq!(alone.outcome, Outcome::ProviderError);
    assert_eq!(alone.reason.as_deref(), Some(REDIRECT_SCOUT));
    // A session's persona is never another one: the request is refused.
    let pinned = within(Box::pin(lab.pipeline.fetch(FetchOrder {
        pin: Some(scout),
        ..get(Level::Emulated, &url)
    })))
    .await;
    assert_eq!(pinned.outcome, Outcome::ProviderError);
    assert_eq!(pinned.reason.as_deref(), Some(SESSION_PERSONA_CONFLICT));
    assert_eq!(count(&other, "/open").await, 0, "the scout read its site");
    // Anybody else follows. Where the scout makes the first attempt, not
    // knowing where it leads, it stops at the redirect again.
    let read = within(Box::pin(lab.pipeline.fetch(get(Level::Emulated, &url)))).await;
    assert_eq!(read.outcome, Outcome::Ok, "{:?}", read.reason);
    let (last, before) = read.attempts.split_last().unwrap();
    assert_ne!(last.persona_id, Some(scout));
    assert!(
        before
            .iter()
            .all(|one| one.reason.as_deref() == Some(REDIRECT_SCOUT))
    );
    assert_eq!(count(&other, "/open").await, 1);
    lab.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn an_attempt_stopped_at_a_hop_gives_back_the_breakers_trial_and_counts_as_a_page() {
    let mut world = World::new(3, SITES);
    rules(&world);
    let site = "free.example";
    let breaker = world.verdicts.breaker_rules(site);
    for _ in 0..breaker.threshold {
        let now = world.now();
        world
            .backend
            .breaker_block(site, &breaker, now)
            .await
            .unwrap();
    }
    tokio::time::sleep(Duration::from_hours(3)).await;
    world.script.then(stopped(
        START,
        "https://enforced.example/open",
        ROBOTS_UNAVAILABLE,
    ));
    let began = world.now();
    let read = world
        .pipeline
        .fetch(get(Level::Emulated, START))
        .await
        .unwrap();
    assert_eq!(read.outcome, Outcome::Ok, "{:?}", read.reason);
    assert_eq!(read.attempts.len(), 2);
    assert!(
        // The pause before another persona tries is drawn, and may pass a
        // minute; a trial that was kept is held for ten.
        world.now() - began < chrono::Duration::minutes(5),
        "the next attempt waited for a trial nobody held: {}",
        world.now() - began
    );
    let held = world.backend.breaker(site).unwrap();
    assert_eq!(held.trial_started_at, None);
    // The site was asked twice: both are pages of the personas' days.
    let asked: u32 = (0..3)
        .filter_map(|one| world.backend.domain_state(id(one), site))
        .map(|state| state.requests_today)
        .sum();
    assert_eq!(asked, 2);
    world.shut_down().await;
}

/// The draw of a scout ranks the personas by a seed of the site and of
/// each: one of three, always the same, comes first. Each makes the
/// attempt in turn, so that one of them is first in the draw.
#[tokio::test(start_paused = true)]
async fn whoever_a_redirect_led_toward_a_site_is_never_chosen_as_its_scout() {
    for attempter in 0..3 {
        let mut world = World::new(3, SITES);
        rules(&world);
        world.script.then(stopped(
            START,
            "https://enforced.example/open",
            ROBOTS_UNAVAILABLE,
        ));
        let others = (0..3).filter(|one| *one != attempter).map(id).collect();
        let read = world
            .pipeline
            .fetch(FetchOrder {
                exclude: others,
                ..get(Level::Emulated, START)
            })
            .await
            .unwrap();
        assert_eq!(read.outcome, Outcome::Ok, "{attempter}: {:?}", read.reason);
        let scout = world.backend.scout_of("enforced.example");
        assert!(
            scout.is_some() && scout != Some(id(attempter)),
            "{attempter}: the persona that was led there became the scout"
        );
        world.shut_down().await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_caller_that_hung_up_while_the_file_of_where_it_was_led_was_had_is_told_so() {
    let mut world = World::new(4, SITES);
    rules(&world);
    world.script.takes(Duration::from_secs(10));
    let open = "https://enforced.example/open";
    world
        .script
        .when(move |job| (job.url.path() != "/robots.txt").then(|| led(job.url.as_str(), open)));
    // The first request's scout asks for the file; the second waits for it.
    let pipeline = world.pipeline.clone();
    let first = tokio::spawn(async move {
        pipeline
            .fetch(get(Level::Human, "https://a.example/x"))
            .await
            .unwrap()
    });
    tokio::time::sleep(Duration::from_secs(1)).await;
    let request = RequestId::new();
    let waited = tokio::time::timeout(
        Duration::from_secs(13),
        world
            .pipeline
            .fetch_sync_as(request, get(Level::Human, "https://b.example/y")),
    )
    .await;
    assert!(waited.is_err(), "the caller did not hang up: {waited:?}");
    let first = first.await.unwrap();
    assert_eq!(first.outcome, Outcome::Ok, "{:?}", first.reason);
    tokio::time::sleep(Duration::from_mins(1)).await;
    let records = world.backend.records();
    let record = records
        .iter()
        .find(|record| record.request_id == request)
        .unwrap();
    assert_eq!(record.outcome, Outcome::RobotsDenied);
    assert_eq!(record.reason.as_deref(), Some(ROBOTS_UNAVAILABLE));
    world.shut_down().await;
}

// How many files a request asks for because of where it was led.

/// Every site keeps to its file, and every site's is reported.
const ALL_ENFORCED: &str =
    "defaults: { pacing: fast, active_hours: ignore, robots: enforce }\ndomains: {}\n";
const ALL_REPORTED: &str =
    "defaults: { pacing: fast, active_hours: ignore, robots: report }\ndomains: {}\n";

/// A page of the `n`th of many sites.
fn nth(n: usize) -> String {
    format!("https://s{n}.example/open")
}

/// [`START`], whose tab went through a page of each of `sites` by no HTTP
/// redirect: a script, a `meta` refresh or a form that sent itself, which the
/// browser reports as documents of the tab and nothing else.
fn through(sites: std::ops::RangeInclusive<usize>) -> AttemptOutput {
    let on_the_way: Vec<String> = sites.map(nth).collect();
    let documents: Vec<&str> = std::iter::once(START)
        .chain(on_the_way.iter().map(String::as_str))
        .collect();
    shown(START, &documents, documents.last().unwrap(), false)
}

/// The hosts whose `robots.txt` was asked for, besides [`START`]'s own.
fn asked_elsewhere(world: &World) -> Vec<String> {
    let mut hosts: Vec<String> = world
        .script
        .urls()
        .iter()
        .filter(|url| url.ends_with("/robots.txt"))
        .map(|url| Url::parse(url).unwrap().host_str().unwrap().to_owned())
        .filter(|host| host != "free.example")
        .collect();
    hosts.sort();
    hosts
}

fn hosts(sites: std::ops::RangeInclusive<usize>) -> Vec<String> {
    sites.map(|n| format!("s{n}.example")).collect()
}

#[tokio::test(start_paused = true)]
async fn a_request_asks_for_five_files_of_where_it_was_led_and_for_no_more() {
    for (policy, wish) in [
        (ALL_ENFORCED, RobotsWish::Policy),
        (ALL_REPORTED, RobotsWish::Enforce),
        (ALL_REPORTED, RobotsWish::Policy),
    ] {
        let enforced = (policy, wish) != (ALL_REPORTED, RobotsWish::Policy);
        let mut world = World::new(4, policy);
        rules(&world);
        world.script.then(through(1..=60));
        let order = FetchOrder {
            robots: wish,
            ..get(Level::Human, START)
        };
        let report = world.pipeline.fetch(order).await.unwrap();
        tokio::time::sleep(Duration::from_mins(10)).await;

        assert_eq!(asked_elsewhere(&world), hosts(1..=5), "{wish:?}");
        for n in 1..=60 {
            let scout = world.backend.scout_of(&format!("s{n}.example"));
            assert_eq!(scout.is_some(), n <= 5, "{wish:?}: the scout of site {n}");
        }
        // Nobody asked about the sixth, and the result says so of it.
        let told = robots(&report);
        assert_eq!(told["url"], nth(6), "{wish:?}");
        assert_eq!(told["fetched"], false, "{wish:?}");
        assert_eq!(told["allowed"], !enforced, "{wish:?}");
        assert_eq!(report.attempts.len(), 1);
        let kept = report
            .last
            .as_ref()
            .and_then(|last| last.page.as_ref())
            .is_some_and(|page| page.dom_html.is_some());
        assert_eq!(kept, !enforced, "{wish:?}");
        if enforced {
            assert_eq!(report.outcome, Outcome::RobotsDenied);
            assert_eq!(report.reason.as_deref(), Some(ROBOTS_UNAVAILABLE));
            assert_eq!(report.retry_at, None);
        } else {
            assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
        }
        world.shut_down().await;
    }
}

#[tokio::test(start_paused = true)]
async fn five_sites_on_the_way_are_judged_by_their_files() {
    for policy in [ALL_ENFORCED, ALL_REPORTED] {
        let mut world = World::new(4, policy);
        rules(&world);
        world.script.then(through(1..=5));
        let report = world
            .pipeline
            .fetch(get(Level::Human, START))
            .await
            .unwrap();
        assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
        assert_eq!(robots(&report).get("url"), None);
        tokio::time::sleep(Duration::from_mins(10)).await;
        assert_eq!(asked_elsewhere(&world), hosts(1..=5));

        // Known by now, they leave room for five others.
        world.script.then(through(1..=10));
        let more = world
            .pipeline
            .fetch(get(Level::Human, START))
            .await
            .unwrap();
        assert_eq!(more.outcome, Outcome::Ok, "{:?}", more.reason);
        assert_eq!(robots(&more).get("url"), None);
        tokio::time::sleep(Duration::from_mins(10)).await;
        let mut ten = hosts(1..=10);
        ten.sort();
        assert_eq!(asked_elsewhere(&world), ten);
        world.shut_down().await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_disallowed_address_is_named_before_one_nobody_asked_about() {
    let mut world = World::new(4, ALL_REPORTED);
    rules(&world);
    world.script.then(led(START, "https://known.example/open"));
    let first = get(Level::Human, START);
    world.pipeline.fetch(first).await.unwrap();
    tokio::time::sleep(Duration::from_mins(2)).await;

    let private = "https://known.example/private/a";
    let on_the_way: Vec<String> = (1..=6).map(nth).collect();
    let mut documents = vec![START];
    documents.extend(on_the_way.iter().map(String::as_str));
    documents.push(private);
    world.script.then(shown(START, &documents, private, false));
    let report = world
        .pipeline
        .fetch(get(Level::Human, START))
        .await
        .unwrap();
    assert_eq!(report.outcome, Outcome::Ok);
    assert_eq!(robots(&report)["url"], private);
    assert_eq!(robots(&report)["matched_rule"], "Disallow: /private");
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_retry_goes_on_with_the_count_of_the_attempt_before_it() {
    for policy in [ALL_ENFORCED, ALL_REPORTED] {
        // Enough of them: the scout of no site on the way makes the retry.
        let mut world = World::new(12, policy);
        rules(&world);
        let mut failed = through(1..=3);
        failed.classification = timed_out().classification;
        world.script.then(failed);
        world.script.then(through(3..=8));
        let report = world
            .pipeline
            .fetch(get(Level::Human, START))
            .await
            .unwrap();
        assert_eq!(report.attempts.len(), 2);
        let outcome = if policy == ALL_ENFORCED {
            Outcome::RobotsDenied
        } else {
            Outcome::Ok
        };
        assert_eq!(report.outcome, outcome, "{:?}", report.reason);
        assert_eq!(robots(&report)["url"], nth(6));
        tokio::time::sleep(Duration::from_mins(10)).await;
        assert_eq!(asked_elsewhere(&world), hosts(1..=5));
        world.shut_down().await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_jobs_page_led_to_more_sites_than_are_asked_about_ends_and_does_not_wait() {
    let mut world = World::new(4, ALL_ENFORCED);
    // The first site cannot give its file at first: the page waits for it.
    let failed = AtomicBool::new(false);
    world.script.when(move |job| {
        (job.url.path() == "/robots.txt").then(|| {
            let first = job.url.host_str() == Some("s1.example");
            if first && !failed.swap(true, Ordering::SeqCst) {
                server_error(503)
            } else {
                file(job.url.as_str(), 200, RULES)
            }
        })
    });
    // Over redirects, which are what is stored with an attempt.
    let on_the_way: Vec<String> = std::iter::once(START.to_owned())
        .chain((1..=20).map(nth))
        .collect();
    let redirects: Vec<Value> = on_the_way
        .windows(2)
        .map(|hop| json!({ "url": hop[0], "status": 302, "location": hop[1] }))
        .collect();
    world.script.then(page_with(
        START,
        &json!({ "final_url": on_the_way.last().unwrap(), "redirects": redirects }),
    ));
    let request = RequestId::new();
    let (_keep, stop) = watch::channel(false);
    let first = world
        .pipeline
        .fetch_for_job(request, get(Level::Human, START), None, stop.clone())
        .await
        .unwrap();
    let JobFetch::Deferred(deferred) = first else {
        panic!("the page did not wait: {first:?}");
    };
    let wait = (deferred.retry_at.unwrap() - world.now()).to_std().unwrap();
    tokio::time::sleep(wait + Duration::from_secs(1)).await;
    let mut earlier = world.backend.attempts();
    earlier.retain(|attempt| attempt.request_id == request);

    // Taken up again, it judges the way of that attempt; and another job's
    // page is judged as it comes back.
    let again = world
        .pipeline
        .fetch_for_job(
            request,
            get(Level::Human, START),
            Some(earlier),
            stop.clone(),
        )
        .await
        .unwrap();
    assert_eq!(
        asked_elsewhere(&world).len(),
        6,
        "five, and one of them twice"
    );
    world.script.then(through(21..=40));
    let other = world
        .pipeline
        .fetch_for_job(RequestId::new(), get(Level::Human, START), None, stop)
        .await
        .unwrap();
    assert_eq!(asked_elsewhere(&world).len(), 11);
    for (ended, at) in [(again, nth(6)), (other, nth(26))] {
        let JobFetch::Finished(report) = ended else {
            panic!("the page waits: {ended:?}");
        };
        assert_eq!(report.outcome, Outcome::RobotsDenied);
        assert_eq!(report.reason.as_deref(), Some(ROBOTS_UNAVAILABLE));
        assert_eq!(report.retry_at, None);
        assert_eq!(robots(&report)["url"], at);
        assert_eq!(report.attempts.len(), 1);
    }
    world.shut_down().await;
}

/// [`START`], whose tab went through `on_the_way`, the last of which it shows.
fn by_way_of(on_the_way: &[&str]) -> AttemptOutput {
    let mut documents = vec![START];
    documents.extend(on_the_way);
    shown(START, &documents, documents.last().unwrap(), false)
}

#[tokio::test(start_paused = true)]
async fn a_chain_of_four_hosts_of_one_site_is_judged_in_full() {
    let open = "https://account.free.example/open";
    let private = "https://account.free.example/private/a";
    for (last, outcome) in [(open, Outcome::Ok), (private, Outcome::RobotsDenied)] {
        let mut world = World::new(4, ALL_ENFORCED);
        rules(&world);
        world.script.then(by_way_of(&[
            "https://www.free.example/",
            "https://login.free.example/open",
            // Back at the address's own host, which is free.
            "https://free.example/again",
            "https://shop.free.example/open",
            last,
        ]));
        let report = world
            .pipeline
            .fetch(get(Level::Human, START))
            .await
            .unwrap();
        assert_eq!(report.outcome, outcome, "{:?}", report.reason);
        assert_eq!(report.reason, None);
        let named = (last == private).then(|| json!(private));
        assert_eq!(robots(&report).get("url"), named.as_ref());
        assert_eq!(asked_elsewhere(&world).len(), 4);
        world.shut_down().await;
    }
}

#[tokio::test(start_paused = true)]
async fn the_file_of_the_address_asked_for_is_not_counted() {
    // Where it is reported nobody knows it yet when the tab comes back to it.
    let mut world = World::new(4, ALL_REPORTED);
    rules(&world);
    let on_the_way: Vec<String> = std::iter::once("https://free.example/again".to_owned())
        .chain((1..=5).map(nth))
        .collect();
    let on_the_way: Vec<&str> = on_the_way.iter().map(String::as_str).collect();
    world.script.then(by_way_of(&on_the_way));
    let report = world
        .pipeline
        .fetch(get(Level::Human, START))
        .await
        .unwrap();
    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    assert_eq!(robots(&report).get("url"), None);
    tokio::time::sleep(Duration::from_mins(10)).await;
    assert_eq!(asked_elsewhere(&world), hosts(1..=5));
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn hosts_of_the_requests_own_site_count_like_any_other() {
    for policy in [ALL_ENFORCED, ALL_REPORTED] {
        let mut world = World::new(4, policy);
        rules(&world);
        let host = |n: usize| format!("https://h{n}.free.example/open");
        let on_the_way: Vec<String> = (1..=9).map(host).collect();
        let on_the_way: Vec<&str> = on_the_way.iter().map(String::as_str).collect();
        world.script.then(by_way_of(&on_the_way));
        let report = world
            .pipeline
            .fetch(get(Level::Human, START))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_mins(10)).await;
        assert_eq!(
            asked_elsewhere(&world),
            [1, 2, 3, 4, 5].map(|n| format!("h{n}.free.example"))
        );
        assert_eq!(robots(&report)["url"], host(6));
        assert_eq!(robots(&report)["fetched"], false);
        if policy == ALL_ENFORCED {
            assert_eq!(report.outcome, Outcome::RobotsDenied);
            assert_eq!(report.reason.as_deref(), Some(ROBOTS_UNAVAILABLE));
        } else {
            assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
        }
        world.shut_down().await;
    }
}

/// The `n`th of the sites that each send a client on to the next.
fn stop_of(n: usize) -> String {
    format!("way{n}.test")
}

/// A lab whose site's `/0` leads over [`stop_of`] 1 to 7 to a page of the
/// eighth. Each has [`RULES`], for a plain client and for a scout's browser.
async fn long_way(lab: &Lab) -> MockServer {
    let other = MockServer::start().await;
    let robots_txt = ResponseTemplate::new(200).set_body_raw(RULES, "text/plain");
    Mock::given(path("/robots.txt"))
        .respond_with(robots_txt)
        .mount(&other)
        .await;
    for n in 0..8 {
        let to = format!("http://{}/{}", stop_of(n + 1), n + 1);
        Mock::given(path(format!("/{n}")))
            .respond_with(ResponseTemplate::new(302).insert_header("location", to))
            .mount(if n == 0 { &lab.site } else { &other })
            .await;
    }
    Mock::given(path("/8"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(article("Last"), "text/html"))
        .mount(&other)
        .await;
    for host in (1..=8).map(stop_of) {
        for proxy in &lab.proxies {
            proxy.route(&format!("{host}:80"), *other.address());
        }
        let shown = json!({
            "status": 200,
            "dom_html": format!("<html><body><pre>{RULES}</pre></body></html>"),
            "raw_body": {
                "data": RULES, "encoding": "utf8", "bytes": RULES.len(), "truncated": false,
            },
        });
        let file = format!("http://{host}/robots.txt");
        lab.chromium.with(|state| state.pages.insert(file, shown));
    }
    other
}

/// How many files of the sites of [`long_way`] were asked for.
async fn files_of_the_way(lab: &Lab, other: &MockServer) -> usize {
    let typed = lab.chromium.with(|state| {
        let urls = state.navigated.iter().filter_map(|one| one["url"].as_str());
        urls.filter(|url| url.starts_with("http://way") && url.ends_with("/robots.txt"))
            .count()
    });
    typed + count(other, "/robots.txt").await
}

#[tokio::test]
async fn kages_own_clients_ask_for_five_files_of_where_they_were_led_and_for_no_more() {
    for level in [Level::Plain, Level::Emulated] {
        let mut lab = Lab::start(3, 149, ALL_REPORTED).await;
        let other = long_way(&lab).await;
        let report = lab
            .pipeline
            .fetch(get(level, &format!("http://{SITE}/0")))
            .await
            .unwrap();
        assert_eq!(
            report.outcome,
            Outcome::Ok,
            "{level:?}: {:?}",
            report.reason
        );
        assert_eq!(report.last.as_ref().unwrap().redirects.len(), 8);
        assert_eq!(robots(&report)["url"], format!("http://{}/6", stop_of(6)));
        assert_eq!(robots(&report)["fetched"], false);

        // They are asked for after the fetch.
        for _ in 0..400 {
            if files_of_the_way(&lab, &other).await >= 5 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(files_of_the_way(&lab, &other).await, 5, "{level:?}");
        // Level 0 leaves by the proxy of each site's scout in this pool, and
        // so has one of each; level 1 has them for the files alone.
        for n in 1..=8 {
            let scout = lab.backend.scout(&stop_of(n)).await.unwrap();
            let expected = level == Level::Plain || n <= 5;
            assert_eq!(scout.is_some(), expected, "{level:?}: site {n}");
        }
        lab.shut_down().await;
    }
}

#[tokio::test]
async fn kages_own_clients_led_on_where_files_are_enforced_ask_for_no_more_than_five() {
    // Each file nobody had stops the client, which goes again a few times
    // only: the request ends before the limit, and the page is not read.
    for level in [Level::Plain, Level::Emulated] {
        let mut lab = Lab::start(3, 149, ALL_ENFORCED).await;
        let other = long_way(&lab).await;
        let report = lab
            .pipeline
            .fetch(get(level, &format!("http://{SITE}/0")))
            .await
            .unwrap();
        assert_eq!(report.outcome, Outcome::RobotsDenied, "{level:?}");
        assert_eq!(report.reason.as_deref(), Some(ROBOTS_UNAVAILABLE));
        let asked = files_of_the_way(&lab, &other).await;
        assert!((1..=5).contains(&asked), "{level:?}: {asked}");
        assert_eq!(count(&other, "/8").await, 0, "{level:?}");
        lab.shut_down().await;
    }
}

/// A page that was led to a site whose file nobody knows waits for that
/// file with its answer in hand: what is written meanwhile, the site's
/// scout, its request and what the page says of its reader, waits for a
/// locked table as long as the answer's own records do (F365). A trigger
/// looks at the limit of each.
#[tokio::test]
async fn what_is_written_for_a_page_led_elsewhere_has_the_longer_limit() {
    let mut lab = Lab::start(3, 149, ENFORCED).await;
    other_site(&lab).await;
    let site = kage_crawl::site::of_host(OTHER);
    let reader = lab.personas[0].id;
    lab.backend
        .set_scout(&site, reader, chrono::Utc::now())
        .await
        .unwrap();
    lab.limit_statements().await;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE SEQUENCE scouts; CREATE SEQUENCE files; CREATE SEQUENCE led;
         CREATE FUNCTION patient() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
             IF current_setting('statement_timeout') <> '10min' THEN
                 RAISE EXCEPTION '% under %', TG_ARGV[0], current_setting('statement_timeout');
             END IF; PERFORM nextval(TG_ARGV[0]); RETURN NULL; END $$;
         CREATE TRIGGER patient AFTER INSERT OR UPDATE OR DELETE ON site_scouts
             FOR EACH ROW EXECUTE FUNCTION patient('scouts');
         CREATE TRIGGER patient AFTER INSERT ON requests FOR EACH ROW
             WHEN (NEW.spec ? 'robots') EXECUTE FUNCTION patient('files');
         CREATE TRIGGER patient AFTER INSERT OR UPDATE ON persona_domain_state FOR EACH ROW
             WHEN (NEW.domain = '{OTHER}' AND NEW.persona_id = '{reader}')
             EXECUTE FUNCTION patient('led');"
    )))
    .execute(lab.store().pool())
    .await
    .unwrap();
    let start = format!("http://{SITE}/led");
    let to = format!("http://{OTHER}/open");
    let shown = json!({
        "status": 200,
        "dom_html": article("Open"),
        "final_url": to,
        "redirects": [{ "url": start, "status": 302, "location": to }],
    });
    lab.chromium
        .with(|state| state.pages.insert(start.clone(), shown));
    let read = within(Box::pin(lab.pipeline.fetch(FetchOrder {
        pin: Some(reader),
        max_retries: Some(0),
        ..get(Level::Human, &start)
    })))
    .await;
    assert_eq!(read.outcome, Outcome::Ok, "{:?}", read.reason);
    let written: Vec<bool> = sqlx::query_scalar(
        "SELECT is_called FROM scouts UNION ALL SELECT is_called FROM files
         UNION ALL SELECT is_called FROM led",
    )
    .fetch_all(lab.store().pool())
    .await
    .unwrap();
    assert_eq!(written, [true; 3], "the scout, its request, its reader");
    lab.shut_down().await;
}
