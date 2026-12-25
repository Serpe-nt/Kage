//! Where a request's redirects lead (spec §14, F53): to an address its
//! crawl's `deny` names, or to a site whose scout the persona is. Kage's own
//! clients (levels 0 and 1) are run for real against two sites and stopped
//! before the hop; a browser is scripted, follows by itself, and is judged
//! after the fact.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::lab::{Lab, SITE, article};
use common::{Seen, World, blocked, id, network, page_with, persona, timed_out};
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
    SESSION_PERSONA_CONFLICT,
};
use serde_json::{Value, json};
use tokio::sync::watch;
use url::Url;
use wiremock::matchers::path;
use wiremock::{Mock, MockServer, ResponseTemplate};

/// The site the redirects of [`SITE`] lead to.
const OTHER: &str = "shop.other.test";

/// Every site read at any hour, one page after the other.
const SITES: &str = "defaults: { pacing: fast, active_hours: ignore }\ndomains: {}\n";

/// The reason of what a crawl's `deny` keeps a request from, spelled out.
const REDIRECT_DENIED: &str = "redirect_denied";

/// The one of an attempt whose client stopped at a redirect to a site whose
/// scout its persona is.
const REDIRECT_SCOUT: &str = "redirect_scout";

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

/// A page of a crawl whose `deny` names every address below `/private`.
fn judged(level: Level, url: &str) -> FetchOrder {
    FetchOrder {
        deny: Some(denying("/private/")),
        ..get(level, url)
    }
}

/// Checks that a request was kept from `at`, an address its `deny` names.
fn assert_barred(report: &FetchReport, at: &str, how: &str) {
    assert_eq!(report.outcome, Outcome::ProviderError, "{how}");
    assert_eq!(report.reason.as_deref(), Some(REDIRECT_DENIED), "{how}");
    let last = report.last.as_ref().unwrap();
    assert_eq!(last.final_url.as_deref(), Some(at), "{how}");
}

/// The second site of a lab, behind every proxy.
async fn other_site(lab: &Lab) -> MockServer {
    let other = MockServer::start().await;
    for proxy in &lab.proxies {
        proxy.route(&format!("{OTHER}:80"), *other.address());
    }
    for (at, response) in [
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
async fn kages_own_clients_stop_before_a_hop_that_deny_names() {
    // A page's at both levels, and a crawl's sitemap (`scout`) at level 0.
    for (level, scout) in [
        (Level::Plain, false),
        (Level::Plain, true),
        (Level::Emulated, false),
    ] {
        let mut lab = Lab::start(3, 149, SITES).await;
        let other = other_site(&lab).await;
        let private = format!("http://{OTHER}/private/ledger");

        let denied = lab
            .pipeline
            .fetch(FetchOrder {
                scout,
                ..judged(level, &format!("http://{SITE}/to-private"))
            })
            .await
            .unwrap();
        assert_eq!(
            count(&other, "/private/ledger").await,
            0,
            "{level:?}: a page that the crawl's deny names was asked for"
        );
        // The result names the address that was not read, and how the
        // request came to it. The site was asked for that one redirect.
        assert_barred(&denied, &private, &format!("{level:?}"));
        let last = denied.last.as_ref().unwrap();
        assert_eq!(last.redirects, [format!("http://{SITE}/to-private")]);
        assert_eq!(count(&lab.site, "/to-private").await, 1, "{level:?}");

        let read = lab
            .pipeline
            .fetch(FetchOrder {
                scout,
                ..judged(level, &format!("http://{SITE}/to-open"))
            })
            .await
            .unwrap();
        assert_eq!(read.outcome, Outcome::Ok, "{level:?}: {:?}", read.reason);
        assert_eq!(read.attempts.len(), 1, "{level:?}");
        assert_eq!(count(&other, "/open").await, 1, "{level:?}");
        // Nobody asks a site what a robot may read.
        for site in [&lab.site, &other] {
            assert_eq!(count(site, "/robots.txt").await, 0, "{level:?}");
        }
        lab.shut_down().await;
    }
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

/// The addresses asked for so far.
fn pages(world: &World) -> Vec<String> {
    world.script.urls()
}

const START: &str = "https://free.example/start";
const PRIVATE: &str = "https://enforced.example/private/ledger";

#[tokio::test(start_paused = true)]
async fn a_browsers_page_behind_a_disallowed_redirect_is_dropped() {
    // As a page of a crawl, and as a sitemap its scout asks for.
    for scout in [false, true] {
        let mut world = World::new(4, SITES);
        world.script.then(led(START, PRIVATE));
        let mut order = judged(Level::Human, START);
        if scout {
            let who = world.pipeline.scout_for(&order.url, &[], 1, Level::Human);
            order.pin = Some(who.await.unwrap().unwrap());
            order.scout = true;
            order.arrival = Some(Arrival::Typed);
        }

        let denied = world.pipeline.fetch(order).await.unwrap();

        assert_barred(&denied, PRIVATE, "the page was handed on");
        assert_eq!(denied.retry_at, None);
        // Nothing of the page is kept, and nobody goes there again.
        let last = denied.last.as_ref().unwrap();
        let page = last.page.as_ref().unwrap();
        assert_eq!((last.status, &page.dom_html), (None, &None));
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
        assert_eq!(stored.reason.as_deref(), Some(REDIRECT_DENIED));
        assert_eq!(stored.final_url.as_deref(), Some(PRIVATE));
        world.shut_down().await;
    }
}

#[tokio::test(start_paused = true)]
async fn every_address_on_the_way_is_judged_and_not_only_the_last() {
    let mut world = World::new(4, SITES);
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
    let denied = world
        .pipeline
        .fetch(judged(Level::Fast, START))
        .await
        .unwrap();
    assert_barred(&denied, PRIVATE, "dropped");
    world.shut_down().await;
}

/// A page of the enforced site that a script wrote another address for.
const OPEN: &str = "https://enforced.example/open";

/// What a browser brings back: the page asked for at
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
    // `history.pushState` to a disallowed path asks the site for nothing.
    world.script.then(shown(OPEN, &[OPEN], PRIVATE, false));
    let read = world
        .pipeline
        .fetch(judged(Level::Human, OPEN))
        .await
        .unwrap();
    assert_eq!(read.outcome, Outcome::Ok, "{:?}", read.reason);
    let last = read.last.as_ref().unwrap();
    assert_eq!(last.final_url.as_deref(), Some(PRIVATE));
    assert!(last.page.as_ref().unwrap().dom_html.is_some());
    assert_eq!(pages(&world), [OPEN]);
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_page_that_names_no_documents_or_not_all_is_judged_where_it_was_shown() {
    for over in [
        json!({ "final_url": PRIVATE, "redirects": [], "documents": [] }),
        json!({
            "final_url": PRIVATE, "redirects": [], "documents": [OPEN],
            "documents_truncated": true,
        }),
    ] {
        let mut world = World::new(4, SITES);
        world.script.then(page_with(OPEN, &over));
        let denied = world
            .pipeline
            .fetch(judged(Level::Human, OPEN))
            .await
            .unwrap();
        assert_barred(&denied, PRIVATE, &over.to_string());
        world.shut_down().await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_list_that_was_cut_is_judged_for_what_it_names() {
    let mut world = World::new(4, SITES);
    let last = "https://enforced.example/last";
    world.script.then(shown(OPEN, &[OPEN, PRIVATE], last, true));
    let denied = world
        .pipeline
        .fetch(judged(Level::Human, OPEN))
        .await
        .unwrap();
    assert_barred(&denied, PRIVATE, "dropped");
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn an_address_written_over_the_page_a_file_left_open_is_not_judged() {
    let mut world = World::new(4, SITES);
    // The tab was sent to a file of another site and stayed on its page,
    // which the sidecar names last.
    let file = "https://free.example/file.zip";
    world
        .script
        .then(shown(OPEN, &[OPEN, file, OPEN], PRIVATE, false));
    let read = world
        .pipeline
        .fetch(judged(Level::Human, OPEN))
        .await
        .unwrap();
    assert_eq!(read.outcome, Outcome::Ok, "{:?}", read.reason);
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_fragment_makes_the_last_document_no_hop() {
    let mut world = World::new(4, SITES);
    let part = format!("{OPEN}#part");
    for documents in [json!([START, OPEN]), json!([])] {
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
            .fetch(judged(Level::Human, START))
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
        .fetch(judged(Level::Human, START))
        .await
        .unwrap();
    assert_barred(&denied, PRIVATE, "dropped");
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
        world.script.then(page_with(from, &over));
        let denied = world
            .pipeline
            .fetch(judged(Level::Human, from))
            .await
            .unwrap();
        assert_barred(&denied, PRIVATE, &over.to_string());
        world.shut_down().await;
    }
}

#[tokio::test(start_paused = true)]
async fn the_documents_of_a_flows_steps_are_no_redirects_of_its_page() {
    let mut world = World::new(4, SITES);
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
            ..judged(Level::Human, START)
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
    let documents = [OPEN, "about:blank", "data:text/html,x", OPEN];
    world.script.then(shown(OPEN, &documents, OPEN, false));
    let read = world
        .pipeline
        .fetch(judged(Level::Human, OPEN))
        .await
        .unwrap();
    assert_eq!(read.outcome, Outcome::Ok, "{:?}", read.reason);
    assert_eq!(read.attempts[0].redirects, Vec::<String>::new());
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_document_a_script_sent_the_tab_through_is_judged_though_it_left_it() {
    let mut world = World::new(4, SITES);
    // A script sent the tab to the disallowed page, and that page's own
    // script on: no redirect the browser was answered with names it.
    let home = "https://free.example/home";
    world
        .script
        .then(shown(START, &[START, PRIVATE, home], home, false));
    let denied = world
        .pipeline
        .fetch(judged(Level::Human, START))
        .await
        .unwrap();
    assert_barred(&denied, PRIVATE, "dropped");
    let last = denied.last.as_ref().unwrap();
    assert_eq!(last.redirects, [START]);
    assert_eq!(pages(&world), [START]);
    // Whoever went there read it.
    let reader = denied.attempts[0].persona_id.unwrap();
    let state = world.backend.domain_state(reader, "enforced.example");
    assert!(state.unwrap().last_request_at.is_some());
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_job_taken_up_again_judges_the_last_document_a_script_wrote_over() {
    let mut world = World::new(4, SITES);
    // A script sent the tab to the disallowed page, whose own script wrote
    // an allowed address into the bar.
    let view = "https://enforced.example/view";
    world
        .script
        .then(shown(START, &[START, PRIVATE], view, false));
    let request = RequestId::new();
    let (_keep, stop) = watch::channel(false);
    // The process went away before it judged where the attempt was led: all
    // there is of it is what it stored.
    world
        .pipeline
        .fetch_for_job(request, get(Level::Human, START), None, stop.clone())
        .await
        .unwrap();
    let mut earlier = world.backend.attempts();
    earlier.retain(|attempt| attempt.request_id == request);
    assert_eq!(earlier.last().unwrap().redirects, [START, PRIVATE]);
    let again = world
        .pipeline
        .fetch_for_job(request, judged(Level::Human, START), Some(earlier), stop)
        .await
        .unwrap();
    let JobFetch::Finished(report) = again else {
        panic!("the page did not end: {again:?}");
    };
    assert_eq!(report.outcome, Outcome::ProviderError);
    assert_eq!(report.reason.as_deref(), Some(REDIRECT_DENIED));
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
    let open = "https://enforced.example/open";
    world.script.then(led(START, open));
    let read = world
        .pipeline
        .fetch(judged(Level::Human, START))
        .await
        .unwrap();
    assert_eq!(read.outcome, Outcome::Ok);
    let last = read.last.as_ref().unwrap();
    assert_eq!(last.final_url.as_deref(), Some(open));
    assert!(last.page.as_ref().unwrap().dom_html.is_some());
    assert_eq!(pages(&world), [START]);
    world.shut_down().await;
}

/// A site beside [`OPEN`]'s whose page never answered, or was a file.
const SILENT: &str = "https://silent.example/private/ledger";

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

#[tokio::test(start_paused = true)]
async fn a_document_that_never_answered_books_no_page() {
    let mut world = World::new(2, SITES);
    let now = world.now();
    // One persona is the scout of the page's site; the other one, its only
    // reader, is that of the site the tab was sent to.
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
    assert_eq!(world.backend.scout_of("silent.example"), Some(id(0)));
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_crawls_deny_speaks_of_a_document_that_never_answered() {
    let mut world = World::new(4, SITES);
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
    assert_eq!(denied.reason.as_deref(), Some(REDIRECT_DENIED));
    world.shut_down().await;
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
            // No document names it: only the failure does.
            refused(json!({
                "documents": [], "documents_unanswered": [],
                "redirects": [{ "url": OPEN, "status": 302, "location": SILENT }],
                "final_url": SILENT, "status": null, "dom_html": null, "error": error,
            })),
        ),
    ]
}

#[tokio::test(start_paused = true)]
async fn an_address_broken_off_or_refused_books_no_page() {
    for at in 0..unsaid().len() {
        let (how, output) = unsaid().into_iter().nth(at).unwrap();
        let expected = output.classification.outcome;
        let mut world = World::new(2, SITES);
        let now = world.now();
        for (site, scout) in [("enforced.example", 1), ("silent.example", 0)] {
            world.backend.set_scout(site, id(scout), now).await.unwrap();
        }
        world.script.then(output);
        let read = world.pipeline.fetch(get(Level::Human, OPEN)).await.unwrap();
        assert_eq!(read.outcome, expected, "{how}: {:?}", read.reason);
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
async fn an_address_broken_off_or_refused_is_judged_by_deny() {
    for at in 0..unsaid().len() {
        let mut world = World::new(4, SITES);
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
        assert_eq!(denied.reason.as_deref(), Some(REDIRECT_DENIED), "{how}");
        world.shut_down().await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_page_sent_again_is_typed_and_not_reached_by_the_open_pages_link() {
    let mut world = World::new(4, SITES);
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
    let mut world = World::new(4, SITES);
    world.script.then(sent_on(true));
    let denied = world
        .pipeline
        .fetch(judged(Level::Human, OPEN))
        .await
        .unwrap();
    assert_barred(&denied, SILENT, "a file");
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
        (
            json!(["https://[no-address/", OPEN]),
            Outcome::ProviderError,
        ),
    ] {
        let mut world = World::new(4, SITES);
        world.script.then(page_with(
            OPEN,
            &json!({ "documents": documents, "final_url": PRIVATE }),
        ));
        let read = world
            .pipeline
            .fetch(judged(Level::Human, OPEN))
            .await
            .unwrap();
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

#[tokio::test(start_paused = true)]
async fn a_crawls_deny_speaks_of_chromes_own_try_of_https() {
    for (pattern, outcome, reason) in [
        (
            "^https://enforced",
            Outcome::ProviderError,
            Some(REDIRECT_DENIED),
        ),
        ("^https://other", Outcome::Ok, None),
    ] {
        let mut world = World::new(4, SITES);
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
            Some("/private/"),
            Outcome::ProviderError,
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

/// A page of a site beside [`START`]'s own.
const ELSEWHERE: &str = "https://other.example/page";

/// What Kage's own client (level 1) comes to that stopped at the redirect
/// from `from` to `to` for `reason`: the site answered, and nothing was
/// asked of `to`.
fn stopped(from: &str, to: &str, reason: &str) -> AttemptOutput {
    let mut output =
        AttemptOutput::failed(Outcome::ProviderError, reason, Courtesy::Answered).finally();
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

/// An attempt that stopped at a redirect for its scout is made again by
/// another persona, and so is one whose store could not say whether its
/// persona is the scout. A `POST` never is: its caller sends it.
#[tokio::test(start_paused = true)]
async fn a_post_stopped_for_its_scout_is_not_sent_again_by_another_persona() {
    for reason in [REDIRECT_SCOUT, "store_unavailable"] {
        let mut world = World::new(3, SITES);
        world.script.then(stopped(START, ELSEWHERE, reason));
        let report = world
            .pipeline
            .fetch(post(Level::Emulated, START))
            .await
            .unwrap();
        assert_eq!(report.outcome, Outcome::ProviderError);
        assert_eq!(report.reason.as_deref(), Some(reason));
        assert_eq!(pages(&world), [START], "the POST was sent again");
        // A GET is made again.
        world.script.then(stopped(START, ELSEWHERE, reason));
        let read = world
            .pipeline
            .fetch(get(Level::Emulated, START))
            .await
            .unwrap();
        assert_eq!(read.outcome, Outcome::Ok, "{reason}: {:?}", read.reason);
        assert_eq!(read.attempts.len(), 2, "{reason}");
        world.shut_down().await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_post_taken_up_again_after_it_stopped_for_its_scout_is_not_sent_again() {
    for reason in [REDIRECT_SCOUT, "store_unavailable"] {
        let mut world = World::new(2, SITES);
        world.script.then(stopped(START, ELSEWHERE, reason));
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
        assert_eq!(report.reason.as_deref(), Some(reason));
        assert_eq!(pages(&world).len(), asked, "the POST was sent again");
        world.shut_down().await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_job_taken_up_again_judges_every_address_its_last_attempt_went_through() {
    let mut world = World::new(4, SITES);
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
    // The process went away before it judged where the attempt was led: all
    // there is of it is what it stored.
    world
        .pipeline
        .fetch_for_job(request, get(Level::Human, START), None, stop.clone())
        .await
        .unwrap();
    let mut earlier = world.backend.attempts();
    earlier.retain(|attempt| attempt.request_id == request);
    let again = world
        .pipeline
        .fetch_for_job(request, judged(Level::Human, START), Some(earlier), stop)
        .await
        .unwrap();
    let JobFetch::Finished(report) = again else {
        panic!("the page did not end: {again:?}");
    };
    assert_eq!(report.outcome, Outcome::ProviderError);
    assert_eq!(report.reason.as_deref(), Some(REDIRECT_DENIED));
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
        let mut world = World::new(1, SITES);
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
    let mut world = World::new(1, SITES);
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
    let mut world = World::new(1, SITES);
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
    let mut world = World::new(1, SITES);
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
    let mut lab = Lab::start(3, 149, SITES).await;
    let other = other_site(&lab).await;
    let site = kage_crawl::site::of_host(OTHER);
    let scout = lab.personas[0].id;
    lab.backend
        .set_scout(&site, scout, jiff::Timestamp::now())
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
    world.script.then(stopped(START, ELSEWHERE, REDIRECT_SCOUT));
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
        world.now() - began < jiff::SignedDuration::from_mins(5),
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

/// [`START`], whose tab went through `on_the_way`, the last of which it shows.
fn by_way_of(on_the_way: &[&str]) -> AttemptOutput {
    let mut documents = vec![START];
    documents.extend(on_the_way);
    shown(START, &documents, documents.last().unwrap(), false)
}

#[tokio::test(start_paused = true)]
async fn a_chain_of_hosts_is_judged_in_full() {
    let open = "https://account.free.example/open";
    let private = "https://account.free.example/private/a";
    for last in [open, private] {
        let mut world = World::new(4, SITES);
        world.script.then(by_way_of(&[
            "https://www.free.example/",
            "https://login.free.example/open",
            // Back at the address's own host.
            "https://free.example/again",
            "https://shop.free.example/open",
            last,
        ]));
        let report = world
            .pipeline
            .fetch(judged(Level::Human, START))
            .await
            .unwrap();
        if last == private {
            assert_barred(&report, private, "the last of the chain");
        } else {
            assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
        }
        world.shut_down().await;
    }
}

/// What is written of where a page was led, the site's scout that is one no
/// more and its reader, waits for a locked table as long as the answer's own
/// records do (F365). A trigger looks at the limit of each.
#[tokio::test]
async fn what_is_written_for_a_page_led_elsewhere_has_the_longer_limit() {
    let mut lab = Lab::start(3, 149, SITES).await;
    other_site(&lab).await;
    let site = kage_crawl::site::of_host(OTHER);
    let reader = lab.personas[0].id;
    lab.backend
        .set_scout(&site, reader, jiff::Timestamp::now())
        .await
        .unwrap();
    lab.limit_statements().await;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE SEQUENCE scouts; CREATE SEQUENCE led;
         CREATE FUNCTION patient() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
             IF current_setting('statement_timeout') <> '10min' THEN
                 RAISE EXCEPTION '% under %', TG_ARGV[0], current_setting('statement_timeout');
             END IF; PERFORM nextval(TG_ARGV[0]); RETURN NULL; END $$;
         CREATE TRIGGER patient AFTER INSERT OR UPDATE OR DELETE ON site_scouts
             FOR EACH ROW EXECUTE FUNCTION patient('scouts');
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
    let written: Vec<bool> =
        sqlx::query_scalar("SELECT is_called FROM scouts UNION ALL SELECT is_called FROM led")
            .fetch_all(lab.store().pool())
            .await
            .unwrap();
    assert_eq!(written, [true; 2], "the scout, its reader");
    lab.shut_down().await;
}
