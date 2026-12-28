//! A flow as one browser attempt (spec §10.5), one layer below the compose
//! stack: the scheduler over Postgres, the real executor, and a mock
//! sidecar that walks the steps and answers the contract's NDJSON stream.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

mod common;

use common::lab::{FLOW_DWELL_MS, HIDDEN, Lab, OnFlow, SITE};
use kage_browser::contract::{ConsoleCapture, FlowAction, PageResult};
use kage_core::domain::{Attempt, BreakerState, Level, Render};
use kage_core::ids::{AttemptId, RequestId};
use kage_core::outcome::Outcome;
use kage_core::schedule::politeness::Courtesy;
use kage_core::schedule::queue::Priority;
use kage_scheduler::pipeline::attempt_seed;
use kage_scheduler::{
    Backend, Capture, FetchOrder, FetchReport, FlowPlan, JobFetch, Keep, SchedulerError,
};
use serde_json::{Value, json};

/// Every request goes to the browser.
const BROWSER_FAST: &str = "defaults: { pacing: fast, active_hours: ignore }\ndomains: {}\n";

fn site(path: &str) -> String {
    format!("http://{SITE}{path}")
}

fn actions(steps: &Value) -> Vec<FlowAction> {
    serde_json::from_value(steps.clone()).expect("steps the contract takes")
}

/// What an `extract` step captures: the document.
fn document() -> Value {
    json!({
        "dom": true, "raw": false, "xhr": null, "console": false,
        "screenshot": null, "pdf": null,
    })
}

/// The names of the steps a sidecar was asked for, in order.
fn asked_steps(asked: &Value) -> Vec<String> {
    asked["actions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|action| action["action"].as_str().unwrap_or_default().to_owned())
        .collect()
}

const SEARCH: [&str; 7] = [
    "goto", "type", "press", "extract", "goto", "extract", "back",
];

/// A search of the shop: its start page, a query typed and sent, the list
/// captured, one product opened and left again.
fn search() -> Value {
    json!([
        { "action": "goto", "url": site("/start") },
        { "action": "type", "selector": "input[name=q]", "text": "lamp" },
        { "action": "press", "key": "Enter" },
        { "action": "extract", "capture": document() },
        { "action": "goto", "url": site("/product/7") },
        { "action": "extract", "capture": document() },
        { "action": "back" },
    ])
}

fn flow(steps: &Value) -> FetchOrder {
    FetchOrder {
        level: Level::Human,
        flow: Some(FlowPlan {
            actions: actions(steps),
            typos: false,
        }),
        ..FetchOrder::get(Lab::url("/start"), Priority::Job)
    }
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
async fn a_flow_is_one_browser_attempt_paced_like_a_person_with_a_capture_per_step() {
    let mut lab = Lab::start(2, 149, BROWSER_FAST).await;
    lab.chromium.with(|sidecar| {
        sidecar
            .pages
            .insert(site("/product/7"), json!({ "title": "A lamp" }));
    });

    let report = lab.pipeline.fetch(flow(&search())).await.unwrap();

    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    let [attempt] = report.attempts.as_slice() else {
        panic!("one attempt, not {:?}", report.attempts);
    };
    assert_eq!(attempt.render, Render::Browser);
    let persona = lab
        .personas
        .iter()
        .find(|persona| Some(persona.id) == attempt.persona_id)
        .unwrap();

    // The sidecar was asked for the whole script once, in the persona's
    // context, and for no navigation beside it.
    let (flows, navigated) = lab
        .chromium
        .with(|sidecar| (sidecar.flows.clone(), sidecar.navigated.clone()));
    assert_eq!(navigated.len(), 0);
    let [asked] = flows.as_slice() else {
        panic!("one flow, not {flows:?}");
    };
    assert_eq!(asked_steps(asked), SEARCH);
    assert_eq!(asked["actions"][0]["url"], site("/start"));
    assert_eq!(asked["actions"][1]["text"], "lamp");
    assert_eq!(asked["actions"][3]["capture"]["dom"], true);
    // Always paced: the persona's own dwell on every page it arrives at,
    // never below what the policy allows; every time from the attempt's
    // seed, so the same flow replays.
    let pace = &asked["behavior"]["pace"];
    assert!(pace.is_object(), "{asked}");
    assert_eq!(pace["dwell_ms"], Value::Null);
    let policy = lab.policies.current().domains.resolve(SITE);
    assert_eq!(
        pace["min_dwell_ms"].as_u64(),
        u64::try_from(policy.min_dwell.get().as_millis()).ok()
    );
    let seed = attempt_seed(&persona.seed, report.request, 1);
    assert_eq!(attempt.seed, Some(seed));
    assert_eq!(asked["behavior"]["seed"], seed.to_string());
    assert_eq!(asked["behavior"]["typos"], false);
    // The page it ends on is always captured: the classifier reads it.
    assert_eq!(asked["capture"]["dom"], true);
    assert_eq!(
        asked["timeout_ms"].as_u64(),
        u64::try_from(lab.config.browser.timeout.get().as_millis()).ok()
    );

    // Every step as it ran, and what the capturing ones brought back.
    let last = report.last.as_ref().unwrap();
    let run = last.flow.as_ref().expect("the attempt ran a flow");
    assert!(run.ok);
    assert_eq!(run.failed(), None);
    let names: Vec<&str> = run.steps.iter().map(|step| step.action.as_str()).collect();
    assert_eq!(names, SEARCH);
    for (step, index) in run.steps.iter().zip(0_u32..) {
        assert_eq!(step.index, index);
        assert!(step.ok);
        assert_eq!(step.error, None);
        assert_eq!(step.paced_ms, Some(7));
        assert_eq!(step.capture.is_some(), matches!(index, 3 | 5), "{index}");
    }
    let listing = run.steps[3].capture.as_ref().unwrap();
    assert_eq!(listing.final_url, site("/start"));
    let product = run.steps[5].capture.as_ref().unwrap();
    assert_eq!(product.final_url, site("/product/7"));
    assert_eq!(product.title.as_deref(), Some("A lamp"));
    // The flow went back: the page it ended on is the list's.
    assert_eq!(last.final_url.as_deref(), Some(site("/start").as_str()));

    // The browser stays the persona's, open for what comes next.
    assert_eq!(lab.chromium.with(|sidecar| sidecar.closed.len()), 0);
    assert_eq!(lab.manager.contexts().open(), [persona.id]);

    // A capture is kept as a request and a result of its own; the flow's
    // attempt stays with the flow's request.
    let product = &PageResult {
        capture_notes: serde_json::from_value(json!([
            { "capture": "screenshot", "kind": "not_taken", "message": "the page is too tall" },
        ]))
        .unwrap(),
        missing: serde_json::from_value(json!([
            { "what": "screenshot", "reason": "unreadable" },
        ]))
        .unwrap(),
        side_effects: serde_json::from_value(json!(["resize", "beforeprint", "afterprint"]))
            .unwrap(),
        console: serde_json::from_value(json!([
            { "level": "warning", "source": "console-api", "text": "out of stock", "url": null },
        ]))
        .unwrap(),
        console_capture: ConsoleCapture::BrowserLog,
        ..product.as_ref().clone()
    };
    let kept = lab
        .pipeline
        .keep_capture(Capture {
            page: product,
            keep: Keep {
                dom: true,
                ..Keep::default()
            },
            api_key: None,
            job: None,
            lease: None,
            session: None,
            persona: report.persona.clone(),
            extract: Some(kage_extract::Options::default()),
            spec: json!({ "flow": report.request, "step": 5, "action": "extract" }),
            level: Level::Human,
        })
        .await
        .unwrap();
    assert_ne!(kept.request, report.request);
    assert_eq!((kept.outcome, kept.status), (Outcome::Ok, Some(200)));
    let store = lab.store();
    let stored = store.requests().get(kept.request).await.unwrap().unwrap();
    assert_eq!(stored.url, site("/product/7"));
    assert_eq!(stored.domain, SITE);
    assert_eq!(stored.outcome, Some(Outcome::Ok));
    assert_eq!(stored.spec["step"], 5);
    let result = store
        .results()
        .get_by_request(kept.request)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        result.final_url.as_deref(),
        Some(site("/product/7").as_str())
    );
    assert_eq!(
        result.persona.as_ref().map(|persona| persona.id),
        Some(persona.id)
    );
    // What came of the step's own picture is said with its own result (F333).
    let [note] = result.visit.capture_notes.as_slice() else {
        panic!("one note, not {:?}", result.visit.capture_notes);
    };
    assert_eq!(
        (note.capture.as_str(), note.kind.as_str()),
        ("screenshot", "not_taken")
    );
    // So are the events its captures fired in the page (F583).
    assert_eq!(
        result.visit.side_effects,
        ["resize", "beforeprint", "afterprint"]
    );
    // So is the page's log, where the step asked for it (F610).
    let Some([entry]) = result.visit.console.as_deref() else {
        panic!("one entry, not {:?}", result.visit.console);
    };
    assert_eq!(
        (entry.level.as_str(), entry.text.as_str()),
        ("warning", "out of stock")
    );
    // So is what it lacks (F266).
    let [part] = result.visit.missing.as_slice() else {
        panic!("one part, not {:?}", result.visit.missing);
    };
    assert_eq!(
        (part.what.as_str(), part.reason.as_str()),
        ("screenshot", "unreadable")
    );
    assert_eq!(
        store
            .attempts()
            .list_for_request(kept.request)
            .await
            .unwrap()
            .len(),
        0
    );

    // A step that did not ask for the log has none, which is not an empty one.
    let unasked = PageResult {
        console: Vec::new(),
        console_capture: ConsoleCapture::NotRequested,
        ..product.clone()
    };
    let kept = lab
        .pipeline
        .keep_capture(Capture {
            page: &unasked,
            keep: Keep::default(),
            api_key: None,
            job: None,
            lease: None,
            session: None,
            persona: report.persona.clone(),
            extract: None,
            spec: json!({ "flow": report.request, "step": 5, "action": "screenshot" }),
            level: Level::Human,
        })
        .await
        .unwrap();
    let result = lab
        .store()
        .results()
        .get_by_request(kept.request)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.visit.console, None);
    lab.shut_down().await;
}

/// F501: what a flow captured is stored as a request that has ended before its
/// result is. Where the server goes away in between, here at a result that is
/// refused, no request is left open.
#[tokio::test]
async fn a_capture_whose_result_is_not_written_leaves_no_request_open() {
    let mut lab = Lab::start(2, 149, BROWSER_FAST).await;
    let report = lab.pipeline.fetch(flow(&search())).await.unwrap();
    let run = report.last.as_ref().unwrap().flow.as_ref().unwrap();
    let page = run.steps[3].capture.as_ref().unwrap();
    let pool = lab.store().pool().clone();
    sqlx::raw_sql(
        "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN RAISE EXCEPTION 'refused' USING ERRCODE = '40001'; END $$;
         CREATE TRIGGER refuse BEFORE INSERT ON results
             FOR EACH ROW EXECUTE FUNCTION refuse()",
    )
    .execute(&pool)
    .await
    .unwrap();
    let kept = lab
        .pipeline
        .keep_capture(Capture {
            page,
            keep: Keep {
                dom: true,
                ..Keep::default()
            },
            api_key: None,
            job: None,
            lease: None,
            session: None,
            persona: report.persona.clone(),
            extract: None,
            spec: json!({ "flow": report.request, "step": 3, "action": "extract" }),
            level: Level::Human,
        })
        .await;
    assert!(kept.is_err(), "the result was written");
    let stored: Vec<(bool, Option<String>)> = sqlx::query_as(
        "SELECT finished_at IS NULL, outcome FROM requests WHERE spec @> '{\"step\": 3}'",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(stored, [(false, Some("ok".to_owned()))]);
    lab.shut_down().await;
}

#[tokio::test]
async fn a_tab_a_flows_page_opened_is_reported_with_the_step_that_opened_it() {
    let mut lab = Lab::start(2, 149, BROWSER_FAST).await;
    // The round's flow (flows-02): the step after the first opens a tab of
    // another site, which the sidecar keeps behind the flow's page and
    // closes with the flow (F184).
    lab.chromium.with(|sidecar| {
        sidecar.next_flows.push_back(json!({
            "opened": { "1": ["https://other.example/terms"] },
        }));
    });

    let report = lab.pipeline.fetch(flow(&search())).await.unwrap();

    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    let last = report.last.as_ref().unwrap();
    let run = last.flow.as_ref().unwrap();
    let opened: Vec<(&str, &[String])> = run
        .steps
        .iter()
        .map(|step| (step.action.as_str(), step.opened_tabs.as_slice()))
        .collect();
    assert_eq!(
        opened[1],
        ("type", &["https://other.example/terms".to_owned()][..])
    );
    assert!(
        opened
            .iter()
            .enumerate()
            .all(|(index, (_, tabs))| index == 1 || tabs.is_empty()),
        "{opened:?}"
    );
    // The page the flow ended on is its own, not the tab's.
    assert_eq!(last.final_url.as_deref(), Some(site("/start").as_str()));
    lab.shut_down().await;
}

#[tokio::test]
async fn a_request_may_slow_a_flow_down_but_never_below_the_policys_dwell() {
    let rules = "defaults: { pacing: fast, active_hours: ignore, min_dwell: 3s }\n\
                 domains: {}\n";
    let mut lab = Lab::start(1, 149, rules).await;
    let with_dwell = |millis: u64| FetchOrder {
        behavior: Some(kage_scheduler::BehaviorWish {
            dwell: Some(std::time::Duration::from_millis(millis)),
            ..kage_scheduler::BehaviorWish::default()
        }),
        ..flow(&json!([{ "action": "goto", "url": site("/start") }]))
    };

    let slow = lab.pipeline.fetch(with_dwell(9_000)).await.unwrap();
    let hasty = lab.pipeline.fetch(with_dwell(200)).await.unwrap();

    assert_eq!(slow.outcome, Outcome::Ok, "{:?}", slow.reason);
    assert_eq!(hasty.outcome, Outcome::Ok, "{:?}", hasty.reason);
    let flows = lab.chromium.with(|sidecar| sidecar.flows.clone());
    let paces: Vec<(Option<u64>, Option<u64>)> = flows
        .iter()
        .map(|asked| {
            let pace = &asked["behavior"]["pace"];
            (pace["dwell_ms"].as_u64(), pace["min_dwell_ms"].as_u64())
        })
        .collect();
    // What was asked for where it is allowed; the policy's floor where it
    // is not.
    assert_eq!(
        paces,
        [(Some(9_000), Some(3_000)), (Some(3_000), Some(3_000))]
    );
    let applied = slow.last.as_ref().unwrap().behavior.as_ref().unwrap();
    assert!(applied.from_request);
    assert_eq!(applied.dwell, Some(std::time::Duration::from_secs(9)));
    lab.shut_down().await;
}

/// QA round three's extract-04 and extract-07, and F88: a flow's pages are
/// kept up to the job's bound when it names one, else the operator's
/// `http.max_body_bytes`. The sidecar is never sent none: the operator's
/// where only the last page is captured, which is judged by it and then cut
/// to the job's, and the job's where a step or the body as it was sent is.
#[tokio::test]
async fn a_flows_pages_are_kept_up_to_the_jobs_bound() {
    let mut lab = Lab::start(1, 149, BROWSER_FAST).await;
    let bounded = |steps: &Value| FetchOrder {
        max_body_bytes: Some(100),
        ..flow(steps)
    };
    let goto = json!({ "action": "goto", "url": site("/start") });

    let report = lab.pipeline.fetch(bounded(&json!([goto]))).await.unwrap();
    let unbounded = lab
        .pipeline
        .fetch(flow(&json!([{ "action": "goto", "url": site("/start") }])))
        .await
        .unwrap();

    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    assert_eq!(unbounded.outcome, Outcome::Ok, "{:?}", unbounded.reason);
    let kept = |report: &FetchReport| {
        let last = report.last.as_ref().unwrap();
        let page = last.page.as_ref().unwrap();
        (page.dom_html.clone().unwrap(), last.body_cut())
    };
    let (whole, cut) = kept(&unbounded);
    assert!(whole.len() > 100 && !cut);
    assert_eq!(kept(&report), (whole[..100].to_owned(), true));

    let captures = bounded(&json!([goto, { "action": "extract", "capture": document() }]));
    lab.pipeline.fetch(captures).await.unwrap();
    let mut raw = bounded(&json!([goto]));
    raw.capture.raw = true;
    lab.pipeline.fetch(raw).await.unwrap();
    let flows = lab.chromium.with(|sidecar| sidecar.flows.clone());
    let asked: Vec<&Value> = flows.iter().map(|asked| &asked["max_body_bytes"]).collect();
    assert_eq!(asked, [10_000_000, 10_000_000, 100, 100]);

    // A last page that is a wall is one, though the job keeps less of it
    // than says so.
    let wall = format!(
        "<html><head><title>Are you a robot?</title></head><body>{}\
         <div class=\"g-recaptcha\" data-sitekey=\"k\"></div></body></html>",
        "<p></p>".repeat(20)
    );
    lab.chromium.with(|sidecar| {
        sidecar
            .next_flows
            .push_back(json!({ "final": { "dom_html": wall } }));
    });
    let mut walled = bounded(&json!([goto]));
    walled.max_retries = Some(0);
    let walled = lab.pipeline.fetch(walled).await.unwrap();
    assert_eq!(walled.outcome, Outcome::Captcha, "{:?}", walled.reason);
    assert_eq!(kept(&walled), (wall[..100].to_owned(), true));
    lab.shut_down().await;
}

#[tokio::test]
async fn a_flow_at_level_two_rests_its_hand_and_dwells_the_policys_own_time() {
    let rules = "defaults: { pacing: fast, active_hours: ignore, min_dwell: 3s }\n\
                 domains: {}\n";
    let mut lab = Lab::start(1, 149, rules).await;
    let at = |level| FetchOrder {
        level,
        ..flow(&json!([{ "action": "goto", "url": site("/start") }]))
    };

    let still = lab.pipeline.fetch(at(Level::Fast)).await.unwrap();
    let person = lab.pipeline.fetch(at(Level::Human)).await.unwrap();

    assert_eq!(still.outcome, Outcome::Ok, "{:?}", still.reason);
    assert_eq!(person.outcome, Outcome::Ok, "{:?}", person.reason);
    let flows = lab.chromium.with(|sidecar| sidecar.flows.clone());
    let paces: Vec<&Value> = flows
        .iter()
        .map(|asked| &asked["behavior"]["pace"])
        .collect();
    // Level 2: the floor drawn upward, the hand at rest.
    assert_eq!(paces[0]["dwell_ms"], 4_500);
    assert_eq!(paces[0]["min_dwell_ms"], 3_000);
    assert_eq!(paces[0]["wander"], false);
    // Level 3: the persona's own dwell, the hand as a person's.
    assert_eq!(paces[1]["dwell_ms"], Value::Null);
    assert_eq!(paces[1]["wander"], Value::Null);
    let applied = still.last.as_ref().unwrap().behavior.as_ref().unwrap();
    assert!(!applied.from_request);
    assert_eq!(applied.dwell, Some(std::time::Duration::from_millis(4_500)));
    // The result says what the browser did, not what it was asked for, or
    // nothing where nothing was (F705).
    for report in [&still, &person] {
        let done = report.visit.behavior.as_ref().unwrap();
        assert_eq!(done.dwell_ms, Some(FLOW_DWELL_MS));
        assert_eq!((done.moves, done.notches), (Some(1), Some(0)));
    }
    // A flow that came to no page dwelt on none, whatever it asked for.
    lab.chromium.with(|sidecar| {
        sidecar.next_flows.push_back(json!({
            "fail": { "index": 0, "error": "timeout: the page did not load" },
        }));
    });
    let nowhere = lab.pipeline.fetch(at(Level::Fast)).await.unwrap();
    let done = nowhere.visit.behavior.as_ref().unwrap();
    assert_eq!((done.dwell_ms, done.moves), (None, None));
    lab.shut_down().await;
}

#[tokio::test]
async fn a_step_that_fails_ends_the_flow_and_no_other_persona_tries_the_script() {
    let mut lab = Lab::start(3, 149, BROWSER_FAST).await;
    lab.chromium.with(|sidecar| {
        sidecar.next_flows.push_back(json!({
            "fail": { "index": 1, "error": "selector_not_found: input[name=q]" },
        }));
    });

    let report = lab.pipeline.fetch(flow(&search())).await.unwrap();

    // The script is what failed: the page was served, nobody was turned
    // away, and another household would meet the same page.
    assert_eq!(report.outcome, Outcome::ProviderError);
    assert_eq!(report.reason.as_deref(), Some("flow_step_failed"));
    assert_eq!(report.attempts.len(), 1);
    assert_eq!(report.block, None);
    let last = report.last.as_ref().unwrap();
    let run = last.flow.as_ref().unwrap();
    assert!(!run.ok);
    assert_eq!(run.steps.len(), 2);
    let failed = run.failed().unwrap();
    assert_eq!(failed.index, 1);
    assert_eq!(
        failed.error.as_deref(),
        Some("selector_not_found: input[name=q]")
    );
    assert!(
        last.classification
            .evidence
            .iter()
            .any(|evidence| evidence == "step:1:selector_not_found: input[name=q]"),
        "{:?}",
        last.classification.evidence
    );
    assert_eq!(lab.chromium.with(|sidecar| sidecar.flows.len()), 1);
    // Nothing to answer for.
    let facts = lab.backend.facts(SITE).await.unwrap();
    assert_eq!(
        facts.states[&report.attempts[0].persona_id.unwrap()].cooldown_until,
        None
    );
    assert_eq!(facts.breaker, None);
    lab.shut_down().await;
}

/// Stores a request like that of `first`, as a server left it that went away:
/// with the attempts `earlier` makes for it, and since when its flow may have
/// acted. Returns what it comes to when it is taken up again.
async fn taken_up(
    lab: &Lab,
    first: &FetchReport,
    steps: &Value,
    acted: Option<jiff::Timestamp>,
    earlier: Vec<Attempt>,
) -> FetchReport {
    let (_keep, stop) = tokio::sync::watch::channel(false);
    let id = RequestId::new();
    let store = lab.store();
    let mut request = store.requests().get(first.request).await.unwrap().unwrap();
    request.id = id;
    request.finished_at = None;
    request.outcome = None;
    store.requests().insert(&request).await.unwrap();
    if let Some(at) = acted {
        assert!(store.requests().mark_acted(id, None, at).await.unwrap());
    }
    let mut attempts = Vec::new();
    for attempt in earlier {
        let attempt = Attempt {
            id: AttemptId::new(),
            request_id: id,
            ..attempt
        };
        store.attempts().insert(&attempt).await.unwrap();
        attempts.push(attempt);
    }
    let fetched = lab
        .pipeline
        .fetch_for_job(id, flow(steps), Some(attempts), stop)
        .await
        .unwrap();
    let JobFetch::Finished(report) = fetched else {
        panic!("the flow was not finished: {fetched:?}");
    };
    let record = store.results().get_by_request(id).await.unwrap().unwrap();
    assert_eq!(record.outcome, report.outcome);
    assert_eq!(record.reason, report.reason);
    *report
}

/// The steps of a flow that only reads.
fn reading() -> Value {
    json!([
        { "action": "goto", "url": site("/start") },
        { "action": "extract", "capture": document() },
        { "action": "wait_for", "selector": "#next" },
        { "action": "goto", "url": site("/product/7") },
        { "action": "back" },
    ])
}

/// F455: the server went away between a flow's attempt and its result. An
/// attempt that failed for good is not made again, though the request has
/// retries left; any other is, and so is one that only read the page, as
/// nobody has what it read (D63).
#[tokio::test]
async fn a_flow_taken_up_without_a_result_goes_by_its_last_attempts_word() {
    let mut lab = Lab::start(3, 149, BROWSER_FAST).await;
    let first = lab.pipeline.fetch(flow(&reading())).await.unwrap();
    assert_eq!(first.outcome, Outcome::Ok, "{:?}", first.reason);
    assert!(first.attempts[0].is_final);
    let mut runs = 1;
    let broken = Outcome::ProviderError;
    for (outcome, reason, is_final) in [
        (Outcome::Ok, None, true),
        (broken, Some("flow_step_failed"), true),
        (broken, Some("tab_closed"), true),
        (Outcome::SsrfDenied, Some("ssrf_denied"), true),
        (Outcome::SoftBlock, None, true),
        (Outcome::Timeout, Some("timeout"), false),
        (broken, Some("browser_ended"), false),
        (Outcome::Captcha, None, false),
    ] {
        let earlier = Attempt {
            outcome,
            reason: reason.map(str::to_owned),
            is_final,
            ..first.attempts[0].clone()
        };
        let report = taken_up(&lab, &first, &reading(), None, vec![earlier]).await;
        let ends = if is_final && outcome != Outcome::Ok {
            (outcome, reason)
        } else {
            runs += 1;
            (Outcome::Ok, None)
        };
        assert_eq!((report.outcome, report.reason.as_deref()), ends);
        let ran = lab.chromium.with(|sidecar| sidecar.flows.len());
        assert_eq!(ran, runs, "{outcome:?} {reason:?}");
    }
    lab.shut_down().await;
}

/// F388: a flow that acted is not run again when it is taken up, whatever is
/// known of its end: nothing, that it read all it was asked to, or why it was
/// stopped. An attempt before the one it acted in says nothing of that one.
#[tokio::test]
async fn a_flow_that_acted_is_not_run_again_when_it_is_taken_up() {
    let mut lab = Lab::start(3, 149, BROWSER_FAST).await;
    let first = lab.pipeline.fetch(flow(&search())).await.unwrap();
    assert_eq!(first.outcome, Outcome::Ok, "{:?}", first.reason);
    let done = &first.attempts[0];
    let (during, after) = (
        done.finished_at,
        done.finished_at + jiff::SignedDuration::from_secs(5),
    );
    let attempt = |outcome, reason: Option<&str>, is_final| {
        vec![Attempt {
            outcome,
            reason: reason.map(str::to_owned),
            is_final,
            ..done.clone()
        }]
    };
    let broken = Outcome::ProviderError;
    let acted = Some("flow_acted");
    for (at, earlier, ends) in [
        (during, Vec::new(), (broken, acted)),
        (during, attempt(Outcome::Ok, None, true), (broken, acted)),
        (
            during,
            attempt(Outcome::Captcha, None, false),
            (Outcome::Captcha, acted),
        ),
        (
            after,
            attempt(Outcome::Timeout, Some("timeout"), false),
            (broken, acted),
        ),
        (
            during,
            attempt(broken, Some("flow_step_failed"), true),
            (broken, Some("flow_step_failed")),
        ),
    ] {
        let report = taken_up(&lab, &first, &search(), Some(at), earlier).await;
        assert_eq!((report.outcome, report.reason.as_deref()), ends);
        assert_eq!(lab.chromium.with(|sidecar| sidecar.flows.len()), 1);
    }
    lab.shut_down().await;
}

/// F374: that a flow ran is written down before anything else that may
/// fail, and once more when the database went away under the write.
#[tokio::test]
async fn that_a_flow_ran_is_written_down_whatever_else_fails() {
    let mut lab = Lab::start(2, 149, BROWSER_FAST).await;
    let pool = lab.store().pool().clone();
    for statement in [
        "CREATE SEQUENCE saves",
        "CREATE FUNCTION cut() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN
             IF nextval('saves') = 1 THEN PERFORM pg_terminate_backend(pg_backend_pid()); END IF;
             RETURN NEW;
         END $$",
        "CREATE TRIGGER cut BEFORE INSERT ON attempts FOR EACH ROW EXECUTE FUNCTION cut()",
    ] {
        sqlx::query(statement).execute(&pool).await.unwrap();
    }
    let report = lab.pipeline.fetch(flow(&search())).await.unwrap();
    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    assert_eq!(report.attempts.len(), 1);
    assert_eq!(lab.chromium.with(|sidecar| sidecar.flows.len()), 1);

    // The write arrived and its answer was lost: another session stored the
    // same row before this one was ended. It is stored once, and the flow
    // goes on by it.
    for statement in [
        "CREATE EXTENSION dblink",
        "CREATE OR REPLACE FUNCTION cut() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN
             IF nextval('saves') = 1 THEN
                 PERFORM dblink_exec(
                     'dbname=' || current_database() || ' user=' || current_user,
                     format('INSERT INTO attempts
                             SELECT * FROM jsonb_populate_record(NULL::attempts, %L::jsonb)',
                            to_jsonb(NEW)));
                 PERFORM pg_terminate_backend(pg_backend_pid());
             END IF;
             RETURN NEW;
         END $$",
        "ALTER SEQUENCE saves RESTART",
    ] {
        sqlx::query(statement).execute(&pool).await.unwrap();
    }
    let report = lab.pipeline.fetch(flow(&search())).await.unwrap();
    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    assert_eq!(lab.chromium.with(|sidecar| sidecar.flows.len()), 2);

    // A wall's cooldown cannot be written: the attempt is there.
    for statement in [
        "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN RAISE EXCEPTION 'refused'; END $$",
        "CREATE TRIGGER refuse BEFORE INSERT OR UPDATE ON persona_domain_state
         FOR EACH ROW WHEN (NEW.cooldown_until IS NOT NULL) EXECUTE FUNCTION refuse()",
    ] {
        sqlx::query(statement).execute(&pool).await.unwrap();
    }
    lab.chromium.with(|sidecar| {
        sidecar
            .next_flows
            .push_back(json!({ "final": waf_block() }));
    });
    // One that acted is over, and keeps what it came to (F435).
    let report = lab.pipeline.fetch(flow(&search())).await.unwrap();
    assert_eq!(report.outcome, Outcome::Forbidden);
    assert_eq!(report.reason.as_deref(), Some("flow_acted"));
    assert_eq!(lab.chromium.with(|sidecar| sidecar.flows.len()), 3);
    let written: i64 = sqlx::query_scalar("SELECT count(*) FROM attempts")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(written, 3);

    // Nor does a lost booking take the other tries from the attempt, when the
    // database could not be reached for the first (F398), or the flow's result
    // (F435).
    for statement in [
        "DROP TRIGGER refuse ON persona_domain_state",
        "DELETE FROM persona_domain_state",
        "CREATE TRIGGER refuse BEFORE UPDATE ON persona_domain_state FOR EACH ROW
         WHEN (NEW.last_outcome IS DISTINCT FROM OLD.last_outcome) EXECUTE FUNCTION refuse()",
        "CREATE OR REPLACE FUNCTION cut() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN
             IF nextval('saves') <= 3 THEN PERFORM pg_terminate_backend(pg_backend_pid()); END IF;
             RETURN NEW;
         END $$",
        "ALTER SEQUENCE saves RESTART",
    ] {
        sqlx::query(statement).execute(&pool).await.unwrap();
    }
    let report = lab.pipeline.fetch(flow(&search())).await.unwrap();
    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    let written: i64 = sqlx::query_scalar("SELECT count(*) FROM attempts")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(written, 4);
    lab.shut_down().await;
}

/// F374: a write tried again that meets another worker's record of the same
/// number is refused, not taken for its own; and only a flow that is over
/// has its write tried again, as any other is run again anyway.
#[tokio::test]
async fn a_flows_attempt_tried_again_is_not_taken_for_another_workers() {
    let mut lab = Lab::start(2, 149, BROWSER_FAST).await;
    let pool = lab.store().pool().clone();
    for statement in [
        "CREATE EXTENSION dblink",
        "CREATE SEQUENCE saves",
        "CREATE FUNCTION cut() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN
             IF nextval('saves') = 1 THEN
                 PERFORM dblink_exec(
                     'dbname=' || current_database() || ' user=' || current_user,
                     format('INSERT INTO attempts
                             SELECT * FROM jsonb_populate_record(NULL::attempts, %L::jsonb)',
                            to_jsonb(NEW) || jsonb_build_object('id', gen_random_uuid())));
                 PERFORM pg_terminate_backend(pg_backend_pid());
             END IF;
             RETURN NEW;
         END $$",
        "CREATE TRIGGER cut BEFORE INSERT ON attempts FOR EACH ROW EXECUTE FUNCTION cut()",
    ] {
        sqlx::query(statement).execute(&pool).await.unwrap();
    }
    let error = lab.pipeline.fetch(flow(&search())).await.unwrap_err();
    assert!(
        matches!(&error, SchedulerError::Store(store) if store.is_attempt_number_taken()),
        "{error:?}"
    );

    for statement in [
        "CREATE OR REPLACE FUNCTION cut() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN
             IF nextval('saves') = 1 THEN PERFORM pg_terminate_backend(pg_backend_pid()); END IF;
             RETURN NEW;
         END $$",
        "ALTER SEQUENCE saves RESTART",
    ] {
        sqlx::query(statement).execute(&pool).await.unwrap();
    }
    lab.chromium.with(|sidecar| {
        sidecar.next_flows.push_back(json!({
            "fail": { "index": 0, "error": "timeout: the page did not load in 30000 ms" },
        }));
    });
    let error = lab.pipeline.fetch(flow(&search())).await.unwrap_err();
    assert!(error.is_store_unreachable(), "{error:?}");
    let tries: i64 = sqlx::query_scalar("SELECT last_value FROM saves")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(tries, 1);
    lab.shut_down().await;
}

#[tokio::test]
async fn a_page_that_did_not_arrive_is_tried_again_from_the_first_step() {
    let mut lab = Lab::start(2, 149, BROWSER_FAST).await;
    lab.chromium.with(|sidecar| {
        sidecar.next_flows.push_back(json!({
            "fail": { "index": 0, "error": "timeout: the page did not load in 30000 ms" },
        }));
    });

    let report = lab.pipeline.fetch(flow(&search())).await.unwrap();

    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    assert_eq!(report.attempts.len(), 2);
    assert_eq!(report.attempts[0].outcome, Outcome::Timeout);
    // Both times the whole script, from its first step.
    let flows = lab.chromium.with(|sidecar| sidecar.flows.clone());
    assert_eq!(flows.len(), 2);
    assert_eq!(flows[0]["actions"], flows[1]["actions"]);
    assert_ne!(flows[0]["behavior"]["seed"], flows[1]["behavior"]["seed"]);
    assert!(report.last.as_ref().unwrap().flow.as_ref().unwrap().ok);
    lab.shut_down().await;
}

#[tokio::test]
async fn a_wall_inside_a_flow_sends_another_persona_from_the_first_step() {
    let mut lab = Lab::start(3, 149, BROWSER_FAST).await;
    lab.chromium.with(|sidecar| {
        sidecar.next_flows.push_back(json!({
            // The page became the wall; the step that waited found nothing.
            "fail": { "index": 2, "error": "timeout: no element matched #next" },
            "final": waf_block(),
        }));
    });

    let report = lab.pipeline.fetch(flow(&reading())).await.unwrap();

    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    assert_eq!(report.attempts.len(), 2);
    let (blocked, served) = (&report.attempts[0], &report.attempts[1]);
    // The wall is what the attempt is judged by, not the step that met it.
    assert_eq!(blocked.outcome, Outcome::Forbidden);
    assert_eq!(
        blocked.block.as_ref().unwrap().vendor.as_str(),
        "cloudflare"
    );
    assert_ne!(blocked.persona_id, served.persona_id);
    // The blocked persona left, its window closed, and stays away; the
    // other one ran the whole script.
    let (flows, closed) = lab
        .chromium
        .with(|sidecar| (sidecar.flows.clone(), sidecar.closed.clone()));
    assert_eq!(flows.len(), 2);
    assert_eq!(closed, [flows[0]["context_id"].as_str().unwrap()]);
    assert_eq!(flows[1]["actions"], flows[0]["actions"]);
    let facts = lab.backend.facts(SITE).await.unwrap();
    assert!(
        facts.states[&blocked.persona_id.unwrap()]
            .cooldown_until
            .is_some()
    );
    assert_eq!(
        facts.states[&served.persona_id.unwrap()].cooldown_until,
        None
    );
    let run = report.last.as_ref().unwrap().flow.as_ref().unwrap();
    assert!(run.ok);
    assert_eq!(run.steps.len(), 5);
    lab.shut_down().await;
}

/// F388: the wall came after the flow had typed. Nobody runs it again; the
/// result says so beside what stopped it, and the wall is booked as any other.
#[tokio::test]
async fn a_wall_ends_a_flow_that_acted() {
    let mut lab = Lab::start(3, 149, BROWSER_FAST).await;
    lab.chromium.with(|sidecar| {
        sidecar.next_flows.push_back(json!({
            "fail": { "index": 2, "error": "timeout: no navigation after the key" },
            "final": waf_block(),
        }));
    });

    let report = lab.pipeline.fetch(flow(&search())).await.unwrap();

    assert_eq!(report.outcome, Outcome::Forbidden);
    assert_eq!(report.reason.as_deref(), Some("flow_acted"));
    let [walled] = report.attempts.as_slice() else {
        panic!("one attempt, not {:?}", report.attempts);
    };
    assert_eq!(
        (walled.outcome, &walled.reason),
        (Outcome::Forbidden, &None)
    );
    assert!(!walled.is_final, "only that it acted ended it");
    assert_eq!(lab.chromium.with(|sidecar| sidecar.flows.len()), 1);
    let facts = lab.backend.facts(SITE).await.unwrap();
    let state = &facts.states[&walled.persona_id.unwrap()];
    assert!(state.cooldown_until.is_some());
    lab.shut_down().await;
}

#[tokio::test]
async fn everything_a_flow_visited_passes_the_guard_or_nothing_of_it_is_kept() {
    let mut lab = Lab::start(2, 149, BROWSER_FAST).await;
    lab.chromium.with(|sidecar| {
        // A link of the list led to an address of the host's own network,
        // and a step captured it.
        sidecar.next_flows.push_back(json!({
            "captures": { "5": {
                "url": "http://10.0.0.5/admin",
                "final_url": "http://10.0.0.5/admin",
                "dom_html": "<html><body>router admin</body></html>",
            } },
        }));
    });

    let report = lab.pipeline.fetch(flow(&search())).await.unwrap();

    assert_eq!(report.outcome, Outcome::SsrfDenied);
    assert_eq!(report.reason.as_deref(), Some("ssrf_denied"));
    // No other persona would be led anywhere else.
    assert_eq!(report.attempts.len(), 1);
    let last = report.last.as_ref().unwrap();
    assert_eq!(last.final_url.as_deref(), Some("http://10.0.0.5/admin"));
    // Not one step's capture is handed on, and the window is closed.
    assert_eq!(last.flow, None);
    assert_eq!(last.page.as_ref().unwrap().dom_html, None);
    assert_eq!(lab.chromium.with(|sidecar| sidecar.closed.len()), 1);

    // The same for the page a flow ends on, through a redirect.
    lab.chromium.with(|sidecar| {
        sidecar.next_flows.push_back(json!({
            "final": {
                "final_url": "http://169.254.169.254/latest/meta-data",
                "redirects": [{
                    "url": site("/start"),
                    "status": 302,
                    "location": "http://169.254.169.254/latest/meta-data",
                }],
            },
        }));
    });
    let again = lab.pipeline.fetch(flow(&search())).await.unwrap();
    assert_eq!(again.outcome, Outcome::SsrfDenied);
    assert_eq!(again.attempts.len(), 1);
    lab.shut_down().await;
}

#[tokio::test]
async fn a_flow_whose_tab_went_away_runs_again_only_where_nothing_is_done_twice() {
    // F336: in Firefox a page may close the flow's tab, and either browser
    // may end. `at` is the step that was cut short; `None` for a tab that
    // was gone once every step had succeeded.
    const TAB: &str = "tab_closed: the tab closed before the flow was done";
    const BROWSER: &str = "browser_ended: the browser ended, and the tab closed with it";
    let reads = json!([
        { "action": "goto", "url": site("/start") },
        { "action": "wait_for", "selector": "#next" },
    ]);
    let mut orders = reads.clone();
    orders.as_array_mut().unwrap().insert(
        1,
        json!({ "action": "click", "selector": "#order", "human": null }),
    );
    let (closed, ended) = ("tab_closed", "browser_ended");
    for (steps, at, words, reason, attempts) in [
        (&reads, Some(1), TAB, closed, 1),
        (&reads, None, TAB, closed, 1),
        (&reads, Some(0), BROWSER, ended, 2),
        (&reads, Some(1), BROWSER, ended, 2),
        (&reads, None, BROWSER, ended, 2),
        // The first page, before the click; the click itself; after it. One
        // that acted is not run again (F388).
        (&orders, Some(0), BROWSER, ended, 2),
        (&orders, Some(1), BROWSER, ended, 1),
        (&orders, Some(2), BROWSER, ended, 1),
        (&orders, None, BROWSER, ended, 1),
        (&orders, None, TAB, closed, 1),
    ] {
        let mut lab = Lab::start(2, 149, BROWSER_FAST).await;
        lab.chromium.with(|sidecar| {
            sidecar.next_flows.push_back(json!({
                "fail": at.map(|index| json!({ "index": index, "error": words })),
                "final": {
                    "dom_html": null,
                    "error": { "code": "aborted", "message": words, "net_error": null },
                },
            }));
        });

        let report = lab.pipeline.fetch(flow(steps)).await.unwrap();

        let case = format!("{at:?} {words}: {steps}");
        assert_eq!(report.attempts.len(), attempts, "{case}");
        let first = &report.attempts[0];
        assert_eq!(first.outcome, Outcome::ProviderError, "{case}");
        assert_eq!(first.reason.as_deref(), Some(reason), "{case}");
        if attempts == 1 {
            assert_eq!(report.outcome, Outcome::ProviderError, "{case}");
            let why = if reason == ended {
                "flow_acted"
            } else {
                reason
            };
            assert_eq!(report.reason.as_deref(), Some(why), "{case}");
            // The site answered what it was asked: nothing is booked to it.
            let last = report.last.as_ref().unwrap();
            assert_eq!(last.courtesy, Courtesy::NotTheSite, "{case}");
        } else {
            assert_eq!(report.outcome, Outcome::Ok, "{case}: {:?}", report.reason);
        }
        lab.shut_down().await;
    }
}

/// F388: before a flow clicks or types for the first time, that it does is
/// written down; one that only reads asks for nothing.
#[tokio::test]
async fn a_flow_that_acts_is_marked_and_one_that_reads_is_not() {
    let mut lab = Lab::start(1, 149, BROWSER_FAST).await;
    let reads = json!([
        { "action": "goto", "url": site("/start") },
        { "action": "scroll", "depth": 0.5 },
        { "action": "extract", "capture": document() },
    ]);
    for (steps, permits) in [(&reads, 0), (&search(), 1)] {
        let report = lab.pipeline.fetch(flow(steps)).await.unwrap();
        assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
        let acted = lab.store().requests().acted_at(report.request).await;
        assert_eq!(acted.unwrap().is_some(), permits == 1, "{steps}");
        assert_eq!(report.last.unwrap().acted, permits == 1, "{steps}");
        let given = lab.chromium.with(|sidecar| sidecar.permitted.len());
        assert_eq!(given, permits, "{steps}");
    }
    lab.shut_down().await;
}

/// F388: a flow that was let act too late has sent nothing. It loses its
/// mark and is run again, and the attempt says why.
#[tokio::test]
async fn a_flow_that_was_not_let_act_in_time_has_not_acted() {
    let mut lab = Lab::start(2, 149, BROWSER_FAST).await;
    lab.chromium.with(|sidecar| {
        sidecar.gives_up = true;
        sidecar.next_flows.push_back(json!({
            "fail": { "index": 1, "error": "flow_not_permitted: Kage did not let the flow act in time" },
        }));
    });
    let order = FetchOrder {
        max_retries: Some(0),
        ..flow(&search())
    };

    let report = lab.pipeline.fetch(order).await.unwrap();

    assert_eq!(report.reason.as_deref(), Some("flow_not_permitted"));
    let last = report.last.unwrap();
    assert!(!last.acted && last.classification.retryable);
    assert_eq!(last.courtesy, Courtesy::NotTheSite);
    let acted = lab.store().requests().acted_at(report.request).await;
    assert_eq!(acted.unwrap(), None);
    lab.shut_down().await;
}

/// F631: a flow that was not let act in time is run again by the same persona
/// where no other can serve it.
#[tokio::test]
async fn the_only_persona_runs_a_flow_again_that_was_not_let_act() {
    let mut lab = Lab::start(1, 149, BROWSER_FAST).await;
    lab.chromium.with(|sidecar| {
        // It lets every flow act that asks it to, so this one does not ask:
        // one that is let has acted, and is not run again.
        sidecar.next_flows.push_back(json!({
            "fail": {
                "index": 1, "asked": false,
                "error": "flow_not_permitted: Kage did not let the flow act in time",
            },
        }));
    });

    let report = lab.pipeline.fetch(flow(&search())).await.unwrap();

    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    let [first, second] = report.attempts.as_slice() else {
        panic!("two attempts, not {:?}", report.attempts);
    };
    assert_eq!(first.reason.as_deref(), Some("flow_not_permitted"));
    assert!(first.persona_id.is_some());
    assert_eq!(second.persona_id, first.persona_id);
    lab.shut_down().await;
}

/// F388: the database went away under the write of a flow's mark, which may
/// have arrived all the same, or under the one that takes it back. The flow was
/// not let act, and the mark is taken back once the database answers.
#[tokio::test]
async fn a_flow_that_did_not_act_loses_its_mark_though_a_write_was_lost() {
    // The write of `acted_at` that is lost, and how many there are.
    for (lost, writes) in [(1, 2), (2, 3)] {
        let mut lab = Lab::start(1, 149, BROWSER_FAST).await;
        let pool = lab.store().pool().clone();
        for statement in [
            "CREATE SEQUENCE marks".to_owned(),
            format!(
                "CREATE FUNCTION cut() RETURNS trigger LANGUAGE plpgsql AS
                 $$ BEGIN
                     IF nextval('marks') = {lost} THEN
                         PERFORM pg_terminate_backend(pg_backend_pid());
                     END IF;
                     RETURN NULL;
                 END $$"
            ),
            "CREATE TRIGGER cut BEFORE UPDATE OF acted_at ON requests
             FOR EACH STATEMENT EXECUTE FUNCTION cut()"
                .to_owned(),
        ] {
            let statement = sqlx::query(sqlx::AssertSqlSafe(statement));
            statement.execute(&pool).await.unwrap();
        }
        lab.chromium.with(|sidecar| {
            sidecar.gives_up = true;
            sidecar.next_flows.push_back(json!({
                "fail": { "index": 1, "error": "flow_not_permitted: Kage did not let the flow act in time" },
            }));
        });
        let order = FetchOrder {
            max_retries: Some(0),
            ..flow(&search())
        };

        let report = lab.pipeline.fetch(order).await.unwrap();

        assert_eq!(report.reason.as_deref(), Some("flow_not_permitted"));
        assert!(!report.last.unwrap().acted, "{lost}");
        let acted = lab.store().requests().acted_at(report.request).await;
        assert_eq!(acted.unwrap(), None, "{lost}");
        let written: i64 = sqlx::query_scalar("SELECT last_value FROM marks")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(written, writes, "{lost}");
        lab.shut_down().await;
    }
}

/// The flow's mark was written, but the answer that says so was lost, and so
/// was every try to take the mark back. The next attempt takes it back: each
/// was refused by it, though nothing had been sent. The flow acts once.
#[tokio::test]
async fn a_mark_left_by_a_flow_that_did_not_act_does_not_refuse_the_next_attempt() {
    let mut lab = Lab::start(1, 149, BROWSER_FAST).await;
    let pool = lab.store().pool().clone();
    // The first write is lost and says in `left_at` what it would have
    // written, the four after it, which take it back, are lost as well.
    for statement in [
        "CREATE SEQUENCE marks",
        "CREATE SEQUENCE left_at",
        "CREATE FUNCTION cut() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN
             IF nextval('marks') IN (2, 3, 4, 5) THEN
                 PERFORM pg_terminate_backend(pg_backend_pid());
             END IF;
             RETURN NULL;
         END $$",
        "CREATE FUNCTION tell() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN
             IF (SELECT last_value FROM marks) = 1 THEN
                 PERFORM setval('left_at', (extract(epoch FROM NEW.acted_at) * 1000000)::bigint);
                 PERFORM pg_terminate_backend(pg_backend_pid());
             END IF;
             RETURN NEW;
         END $$",
        "CREATE TRIGGER cut BEFORE UPDATE OF acted_at ON requests
         FOR EACH STATEMENT EXECUTE FUNCTION cut()",
        "CREATE TRIGGER tell BEFORE UPDATE OF acted_at ON requests
         FOR EACH ROW EXECUTE FUNCTION tell()",
    ] {
        sqlx::query(statement).execute(&pool).await.unwrap();
    }
    lab.chromium.with(|sidecar| {
        sidecar.next_flows.push_back(json!({
            "fail": { "index": 1, "error": "flow_not_permitted: Kage did not let the flow act in time" },
        }));
    });
    // The write arrived all the same.
    let arrives = async {
        let mut quiet = pool.acquire().await.unwrap();
        sqlx::query("SET session_replication_role = replica")
            .execute(&mut *quiet)
            .await
            .unwrap();
        loop {
            let written = sqlx::query(
                "UPDATE requests
                 SET acted_at = to_timestamp(0)
                     + (SELECT last_value FROM left_at) * interval '1 microsecond'
                 WHERE (SELECT is_called FROM left_at)",
            )
            .execute(&mut *quiet)
            .await
            .unwrap();
            if written.rows_affected() > 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        quiet.close().await.unwrap();
    };

    let (report, ()) = tokio::join!(lab.pipeline.fetch(flow(&search())), arrives);
    let report = report.unwrap();

    let reasons: Vec<_> = report
        .attempts
        .iter()
        .map(|attempt| attempt.reason.as_deref())
        .collect();
    assert_eq!(reasons, [Some("flow_not_permitted"), None]);
    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    assert!(report.last.unwrap().acted);
    let (permitted, asked) = lab
        .chromium
        .with(|sidecar| (sidecar.permitted.len(), sidecar.flows.len()));
    assert_eq!((permitted, asked), (1, 2));
    // The mark is the second attempt's now.
    let left: i64 = sqlx::query_scalar("SELECT last_value FROM left_at")
        .fetch_one(&pool)
        .await
        .unwrap();
    let acted = lab.store().requests().acted_at(report.request).await;
    assert!(acted.unwrap().unwrap().as_microsecond() > left);
    lab.shut_down().await;
}

/// A sidecar that does not say that a browser closed held the answer to a
/// failed visit and a failed flow for `sidecar.timeout`. The answer comes
/// after 20 s; the persona is nobody's until its browser closed.
#[tokio::test]
async fn an_answer_does_not_wait_for_a_browser_that_takes_long_to_close() {
    let closes = std::time::Duration::from_secs(32);
    let mut lab = Lab::start(1, 149, BROWSER_FAST).await;
    lab.chromium.with(|sidecar| {
        sidecar.close_delay = Some(closes);
        sidecar.pages.insert(site("/start"), waf_block());
    });
    let order = FetchOrder {
        max_retries: Some(0),
        ..flow(&search())
    };
    let asked_at = std::time::Instant::now();

    let report = lab.pipeline.fetch(order).await.unwrap();

    let answered = asked_at.elapsed();
    assert!(report.outcome.is_block(), "{:?}", report.outcome);
    let bound = std::time::Duration::from_secs(20)..std::time::Duration::from_secs(28);
    assert!(bound.contains(&answered), "{answered:?}");
    let contexts = lab.manager.contexts();
    let persona = lab.personas[0].id;
    assert_eq!(contexts.open(), [persona]);
    // Whoever wants its browser next waits for the close.
    assert!(contexts.hold(persona).await.is_none());
    assert!(asked_at.elapsed() >= closes);
    assert_eq!(contexts.open(), []);
    lab.shut_down().await;
}

/// F388: what the sidecar does not know is no word that the flow did nothing:
/// one started anew has forgotten what it let act.
#[tokio::test]
async fn a_flow_whose_permit_nobody_knows_counts_as_having_acted() {
    let mut lab = Lab::start(2, 151, BROWSER_FAST).await;
    lab.chromium.with(|sidecar| sidecar.forgets_permits = true);

    let report = lab.pipeline.fetch(flow(&search())).await.unwrap();

    assert!(report.last.unwrap().acted);
    let acted = lab.store().requests().acted_at(report.request).await;
    assert!(acted.unwrap().is_some());
    lab.shut_down().await;
}

/// F304: a page or a flow whose answer is longer than Kage reads of one
/// ended `sidecar_error` and was made again by the next persona, twice, a
/// flow's click included. It is made once. The persona has read a page of the
/// site; nothing else is booked, and its browser is closed as before.
#[tokio::test]
async fn an_answer_too_large_ends_a_page_and_a_flow_at_once() {
    const MOST: usize = 200_000;
    let steps = json!([
        { "action": "goto", "url": site("/large") },
        { "action": "click", "selector": "#order", "human": null },
        { "action": "extract", "capture": document() },
    ]);
    let page = FetchOrder::get(Lab::url("/large"), Priority::Sync);
    for (order, copies) in [(page, 1), (flow(&steps), 2)] {
        let mut lab = Box::pin(Lab::start_reading(MOST, 3, 163, BROWSER_FAST, |_| {})).await;
        // The document is in a flow's answer twice: as the step's capture and
        // as the page it ended on.
        let serve = |bytes: usize| {
            let html = format!("<html><body>{}</body></html>", "a ".repeat(bytes / 2));
            lab.chromium.with(|sidecar| {
                sidecar
                    .pages
                    .insert(site("/large"), json!({ "dom_html": html }));
            });
        };
        let asked = || {
            lab.chromium
                .with(|sidecar| sidecar.navigated.len() + sidecar.flows.len())
        };

        serve(MOST / copies);
        let report = lab.pipeline.fetch(order.clone()).await.unwrap();

        assert_eq!(report.outcome, Outcome::ProviderError, "{copies}");
        assert_eq!(report.reason.as_deref(), Some("answer_too_large"));
        assert_eq!(report.attempts.len(), 1, "{copies}");
        assert_eq!(asked(), 1, "{copies}");
        let last = report.last.as_ref().unwrap();
        assert_eq!(last.courtesy, Courtesy::NotTheSite, "{copies}");
        // No step is told of: the job's items all name the reason.
        assert_eq!(last.flow, None, "{copies}");
        let facts = lab.backend.facts(SITE).await.unwrap();
        assert_eq!(facts.breaker, None, "{copies}");
        let state = &facts.states[&report.attempts[0].persona_id.unwrap()];
        assert_eq!(state.requests_today, 1, "{copies}");
        assert_eq!(state.cooldown_until, None, "{copies}");
        assert_eq!(state.block_count_24h, 0, "{copies}");
        assert_eq!(lab.chromium.with(|sidecar| sidecar.closed.len()), 1);

        // Half of it is read, by whoever comes next.
        serve(MOST / copies / 2);
        let report = lab.pipeline.fetch(order).await.unwrap();
        assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
        assert_eq!(asked(), 2, "{copies}");
        lab.shut_down().await;
    }
}

#[tokio::test]
async fn a_flow_whose_answer_broke_off_is_not_taken_for_a_page() {
    // The sidecar's failure is not the site's: a script that only read runs
    // again, and one that acted ends there (F336, F388).
    let acted = (Outcome::ProviderError, Some("flow_acted"));
    for (steps, ends, runs) in [(reading(), (Outcome::Ok, None), 2), (search(), acted, 1)] {
        let mut lab = Lab::start(2, 149, BROWSER_FAST).await;
        lab.chromium.with(|sidecar| {
            sidecar.next_flows.push_back(json!({ "interrupted": true }));
        });

        let report = lab.pipeline.fetch(flow(&steps)).await.unwrap();

        assert_eq!((report.outcome, report.reason.as_deref()), ends);
        assert_eq!(report.attempts.len(), runs);
        let broken = &report.attempts[0];
        assert_eq!(broken.outcome, Outcome::ProviderError);
        assert_eq!(broken.reason.as_deref(), Some("sidecar_error"));
        assert_eq!(lab.chromium.with(|sidecar| sidecar.flows.len()), runs);
        // The browser whose state nobody knows was closed.
        assert_eq!(lab.chromium.with(|sidecar| sidecar.closed.len()), 1);
        lab.shut_down().await;
    }
}

/// The page a flow ends on after a `goto` the site answered with no page,
/// as the sidecar reports it: asked for at `url`, the tab still on `tab`.
fn pageless(url: &str, tab: &str, status: u16, redirects: &Value) -> Value {
    json!({
        "url": url,
        "final_url": tab,
        "status": status,
        "headers": [],
        "redirects": redirects,
        "title": null,
        "dom_html": "<html><body>the page before</body></html>",
        "error": { "code": "aborted", "message": "page.goto: net::ERR_ABORTED", "net_error": "ERR_ABORTED" },
    })
}

#[tokio::test]
async fn a_flows_goto_answered_with_no_page_ends_where_the_answer_came_from() {
    // The rule the sidecar's parity suite checks a flow's captures against
    // (`answeredAt` in parity.ts; QA round four b85-01, the reviews of
    // #106): an answer with no page came from where the last redirect
    // pointed, else from the page's `url`, never from the tab's address.
    let mut lab = Lab::start(2, 149, BROWSER_FAST).await;
    let steps = json!([
        { "action": "goto", "url": site("/start") },
        { "action": "goto", "url": site("/no-content") },
    ]);
    for (page, answered) in [
        (
            pageless(&site("/no-content"), &site("/start"), 204, &json!([])),
            site("/no-content"),
        ),
        (
            pageless(&site("/not-modified"), "about:blank", 304, &json!([])),
            site("/not-modified"),
        ),
        (
            pageless(
                &site("/no-content"),
                &site("/start"),
                204,
                &json!([{ "url": site("/no-content"), "status": 302, "location": "/answer?via=redirect" }]),
            ),
            site("/answer?via=redirect"),
        ),
    ] {
        lab.chromium.with(|sidecar| {
            sidecar.next_flows.push_back(json!({ "final": page }));
        });
        let report = lab.pipeline.fetch(flow(&steps)).await.unwrap();
        assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
        let last = report.last.as_ref().unwrap();
        assert_eq!(last.final_url.as_deref(), Some(answered.as_str()));
        // Nothing of the page the tab still shows is the answer's.
        assert_eq!(last.page.as_ref().unwrap().dom_html, None);
    }
    lab.shut_down().await;
}

/// Another site the lab's world serves, which a flow goes on to.
const PAY: &str = "pay.kage.test";

fn pay(path: &str) -> String {
    format!("http://{PAY}{path}")
}

/// A flow that starts on the shop and goes on to the other site.
fn across() -> Value {
    json!([
        { "action": "goto", "url": site("/start") },
        { "action": "extract", "capture": document() },
        { "action": "goto", "url": pay("/checkout") },
    ])
}

#[tokio::test]
async fn a_wall_at_a_flows_later_site_is_booked_to_the_site_that_showed_it() {
    let mut lab = Lab::start(2, 149, BROWSER_FAST).await;
    lab.chromium.with(|sidecar| {
        // The shop's page came; the other site answered with its wall.
        sidecar
            .next_flows
            .push_back(json!({ "final": waf_block() }));
    });

    let report = lab.pipeline.fetch(flow(&across())).await.unwrap();

    // Another persona ran the whole flow again and got through.
    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    let [blocked, served] = report.attempts.as_slice() else {
        panic!("two attempts, not {:?}", report.attempts);
    };
    assert_eq!(blocked.outcome, Outcome::Forbidden);
    assert_eq!(
        blocked.final_url.as_deref(),
        Some(pay("/checkout").as_str())
    );
    let (blocked, served) = (blocked.persona_id.unwrap(), served.persona_id.unwrap());
    assert_ne!(blocked, served);

    // The wall is the other site's: the blocked persona cools there, and
    // its breaker counts the block (jobs-06).
    let there = lab.backend.facts(PAY).await.unwrap();
    let cooled = &there.states[&blocked];
    assert!(cooled.cooldown_until.is_some());
    assert_eq!(cooled.last_outcome, Some(Outcome::Forbidden));
    assert_eq!(cooled.block_count_24h, 1);
    assert_eq!(
        there.breaker.as_ref().map(|breaker| breaker.block_count_1h),
        Some(1)
    );
    // The shop showed no wall: nobody cools there, its breaker counted
    // nothing, and the blocked persona's last word from it is a page.
    let shop = lab.backend.facts(SITE).await.unwrap();
    assert_eq!(shop.breaker, None);
    assert_eq!(shop.states[&blocked].cooldown_until, None);
    assert_eq!(shop.states[&blocked].block_count_24h, 0);
    assert_eq!(shop.states[&blocked].last_outcome, Some(Outcome::Ok));
    // The persona that got through read both sites.
    assert_eq!(there.states[&served].last_outcome, Some(Outcome::Ok));
    assert_eq!(shop.states[&served].last_outcome, Some(Outcome::Ok));
    lab.shut_down().await;
}

/// Opens the other site's breaker an hour ago with a pause of half an
/// hour: it is half open now, and the next request for it is its trial.
async fn half_open_pay(lab: &Lab) {
    lab.half_open(PAY).await;
}

#[tokio::test]
async fn a_flow_that_passed_a_half_open_site_and_came_back_closes_its_breaker() {
    let mut lab = Lab::start(2, 149, BROWSER_FAST).await;
    half_open_pay(&lab).await;
    // To the other site and back: the flow ends on the shop.
    let there_and_back = json!([
        { "action": "goto", "url": site("/start") },
        { "action": "goto", "url": pay("/checkout") },
        { "action": "goto", "url": site("/done") },
    ]);

    let report = lab.pipeline.fetch(flow(&there_and_back)).await.unwrap();

    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    assert_eq!(report.attempts.len(), 1);
    // The flow was the other site's trial, and that site answered: its
    // breaker closed, rather than holding every request for it paused
    // until the trial's timeout.
    let breaker = lab.backend.facts(PAY).await.unwrap().breaker.unwrap();
    assert_eq!(breaker.state, BreakerState::Closed);
    assert_eq!(breaker.trial_started_at, None);
    lab.shut_down().await;
}

#[tokio::test]
async fn a_later_site_named_with_its_root_dot_is_the_same_site() {
    let mut lab = Lab::start(2, 149, BROWSER_FAST).await;
    half_open_pay(&lab).await;
    // F104 with F101: `pay.kage.test.` is the site `pay.kage.test`, and
    // `shop.kage.test.` is the flow's own site, no later one.
    let pay_dotted = |path: &str| format!("http://{PAY}.{path}");
    let dotted = json!([
        { "action": "goto", "url": site("/start") },
        { "action": "goto", "url": pay_dotted("/checkout") },
        { "action": "goto", "url": format!("http://{SITE}./done") },
    ]);

    let report = lab.pipeline.fetch(flow(&dotted)).await.unwrap();

    // The flow was the other site's trial, and closed its breaker.
    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    let breaker = lab.backend.facts(PAY).await.unwrap().breaker.unwrap();
    assert_eq!(breaker.state, BreakerState::Closed);

    // A wall met there, on the page of the dotted name, is that site's.
    lab.chromium.with(|sidecar| {
        sidecar
            .next_flows
            .push_back(json!({ "final": waf_block() }));
    });
    let walled = json!([
        { "action": "goto", "url": site("/start") },
        { "action": "goto", "url": pay_dotted("/checkout") },
    ]);
    let report = lab.pipeline.fetch(flow(&walled)).await.unwrap();
    let blocked = report.attempts[0].persona_id.unwrap();
    assert_eq!(report.attempts[0].outcome, Outcome::Forbidden);
    let there = lab.backend.facts(PAY).await.unwrap();
    assert!(there.states[&blocked].cooldown_until.is_some());
    assert_eq!(lab.backend.facts(SITE).await.unwrap().breaker, None);

    // Nothing is kept under a dotted name.
    for name in [format!("{PAY}."), format!("{SITE}.")] {
        let facts = lab.backend.facts(&name).await.unwrap();
        assert_eq!(facts.breaker, None, "{name}");
        assert!(facts.states.is_empty(), "{name}: {:?}", facts.states);
    }
    lab.shut_down().await;
}

/// F596: so does one that failed on the half-open site's own page without
/// being turned away.
#[tokio::test]
async fn a_flow_that_failed_on_a_half_open_sites_page_gives_its_trial_back() {
    let mut lab = Lab::start(2, 149, BROWSER_FAST).await;
    half_open_pay(&lab).await;
    let steps = json!([
        { "action": "goto", "url": site("/start") },
        { "action": "goto", "url": pay("/checkout") },
        { "action": "click", "selector": "a.missing" },
    ]);
    lab.chromium.with(|sidecar| {
        sidecar.next_flows.push_back(json!({
            "fail": { "index": 2, "error": "selector_not_found: a.missing" },
        }));
    });

    let report = lab.pipeline.fetch(flow(&steps)).await.unwrap();

    assert_eq!(report.reason.as_deref(), Some("flow_step_failed"));
    let breaker = lab.backend.facts(PAY).await.unwrap().breaker.unwrap();
    assert_eq!(breaker.state, BreakerState::Open);
    assert_eq!(breaker.trial_started_at, None);
    assert_eq!(breaker.trips, 1);
    lab.shut_down().await;
}

#[tokio::test]
async fn a_flow_that_ended_before_a_half_open_site_answered_gives_its_trial_back() {
    let mut lab = Lab::start(2, 149, BROWSER_FAST).await;
    half_open_pay(&lab).await;
    let steps = json!([
        { "action": "goto", "url": site("/start") },
        { "action": "click", "selector": "a.checkout" },
        { "action": "goto", "url": pay("/checkout") },
    ]);
    lab.chromium.with(|sidecar| {
        sidecar.next_flows.push_back(json!({
            "fail": { "index": 1, "error": "selector_not_found: a.checkout" },
        }));
    });

    let report = lab.pipeline.fetch(flow(&steps)).await.unwrap();

    assert_eq!(report.reason.as_deref(), Some("flow_step_failed"));
    // The other site was never asked: its pause and counts stay, and the
    // trial is free again at once.
    let breaker = lab.backend.facts(PAY).await.unwrap().breaker.unwrap();
    assert_eq!(breaker.state, BreakerState::Open);
    assert_eq!(breaker.trial_started_at, None);
    assert_eq!(breaker.trips, 1);
    let plain = lab.pipeline.fetch(flow(&across())).await.unwrap();
    assert_eq!(plain.outcome, Outcome::Ok, "{:?}", plain.reason);
    let breaker = lab.backend.facts(PAY).await.unwrap().breaker.unwrap();
    assert_eq!(breaker.state, BreakerState::Closed);
    lab.shut_down().await;
}

/// F422: a flow whose browser did not open ran no step, so it is run, by
/// another persona, and once (F374). The first persona read a page of
/// neither site, and the trials of both went back: the flow that ran closed
/// their breakers.
#[tokio::test]
async fn a_flow_whose_browser_did_not_open_ran_no_step_and_is_run_once() {
    let mut lab = Lab::start(2, 149, BROWSER_FAST).await;
    half_open_pay(&lab).await;
    lab.half_open(SITE).await;
    lab.chromium.with(|sidecar| sidecar.not_starting = 1);

    let report = lab.pipeline.fetch(flow(&across())).await.unwrap();

    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    let reasons: Vec<Option<&str>> = report
        .attempts
        .iter()
        .map(|attempt| attempt.reason.as_deref())
        .collect();
    assert_eq!(reasons, [Some("sidecar_error"), None]);
    let failed = report.attempts[0].persona_id.unwrap();
    let ran = report.attempts[1].persona_id.unwrap();
    assert_ne!(failed, ran);
    assert_eq!(lab.chromium.with(|sidecar| sidecar.flows.len()), 1);
    for site in [SITE, PAY] {
        let facts = lab.backend.facts(site).await.unwrap();
        let breaker = facts.breaker.unwrap();
        assert_eq!(breaker.state, BreakerState::Closed, "{site}");
        let read = |persona| {
            facts
                .states
                .get(persona)
                .map_or(0, |state| state.requests_today)
        };
        assert_eq!((read(&failed), read(&ran)), (0, 1), "{site}");
    }

    // The same when the server went away after the failure was written
    // down: whoever takes the flow up again runs it.
    let (_keep, stop) = tokio::sync::watch::channel(false);
    let id = RequestId::new();
    let store = lab.store();
    let first = store.requests().get(report.request).await.unwrap();
    let mut request = first.unwrap();
    request.id = id;
    request.finished_at = None;
    request.outcome = None;
    store.requests().insert(&request).await.unwrap();
    let earlier = Attempt {
        id: AttemptId::new(),
        request_id: id,
        ..report.attempts[0].clone()
    };
    store.attempts().insert(&earlier).await.unwrap();
    let fetched = lab
        .pipeline
        .fetch_for_job(id, flow(&across()), Some(vec![earlier]), stop)
        .await
        .unwrap();
    let JobFetch::Finished(resumed) = fetched else {
        panic!("the flow was not finished: {fetched:?}");
    };
    assert_eq!(resumed.outcome, Outcome::Ok, "{:?}", resumed.reason);
    assert_eq!(lab.chromium.with(|sidecar| sidecar.flows.len()), 2);
    lab.shut_down().await;
}

#[tokio::test]
async fn a_flows_later_site_with_one_seat_waits_for_another_personas_visit_to_end() {
    // F188 (left-01): the other site has one seat (`fast` with
    // `domain_concurrency: 1`). One persona reads a page of it; a flow that
    // only the other persona may take goes there next. It waits for the
    // reader's visit to end, as a page of the site would, instead of a
    // second address reading the site at once.
    let mut lab = Box::pin(Lab::start_with(2, 149, BROWSER_FAST, |config| {
        config.scheduler.visit_idle =
            kage_core::duration::HumanDuration::new(std::time::Duration::from_secs(3));
        config.scheduler.visitor_wait =
            kage_core::duration::HumanDuration::new(std::time::Duration::from_secs(1));
    }))
    .await;
    let profiles = lab.policy_dir().join("pacing-profiles.yaml");
    let mut text = std::fs::read_to_string(&profiles).unwrap();
    text.push_str(
        "\nsingle:\n  gap_ms: { dist: uniform, min: 300, max: 1200 }\n  burst_pages: { min: 50, max: 50 }\n  burst_break_ms: { dist: uniform, min: 0, max: 0 }\n  daily_cap_per_persona_per_domain: 5000\n  domain_concurrency: 1\n  domain_rpm: 300\n",
    );
    std::fs::write(&profiles, text).unwrap();
    std::fs::write(
        lab.policy_dir().join("domains.yaml"),
        format!(
            "defaults: {{ pacing: fast, active_hours: ignore }}\ndomains:\n  {PAY}:\n    pacing: single\n"
        ),
    )
    .unwrap();
    lab.policies.reload().unwrap();
    let (reader, other) = (lab.personas[0].id, lab.personas[1].id);

    // The visit lasts `visit_idle` from the moment the planner gave the
    // reader its page, which is before the attempt's own `started_at` by
    // however long the attempt took to begin (on a slow runner 0.1 s more
    // for the reader than for the flow: "the flow began 2.9 s after the
    // reader's page", on #57). Before the page was asked for is no later
    // than that moment, so the flow begins three seconds after it at the
    // earliest.
    let asked_at = jiff::Timestamp::now();
    let read = lab
        .pipeline
        .fetch(FetchOrder {
            level: Level::Human,
            exclude: vec![other],
            ..FetchOrder::get(url::Url::parse(&pay("/page")).unwrap(), Priority::Sync)
        })
        .await
        .unwrap();
    assert_eq!(read.outcome, Outcome::Ok, "{:?}", read.reason);
    assert_eq!(read.attempts[0].persona_id, Some(reader));
    let read_at = read.attempts[0].started_at;

    let report = lab
        .pipeline
        .fetch(FetchOrder {
            exclude: vec![reader],
            priority: Priority::Sync,
            ..flow(&across())
        })
        .await
        .unwrap();

    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    assert_eq!(report.attempts[0].persona_id, Some(other));
    // Not before the reader's visit was over: three seconds after its page
    // was given, with nothing more asked of it. A flow that did not wait
    // would begin as soon as the reader's page was read, well within that.
    let began = report.attempts[0].started_at;
    assert!(
        began - asked_at >= jiff::SignedDuration::from_secs(3),
        "the flow began {} after the reader's page was asked for ({} after it began)",
        began - asked_at,
        began - read_at
    );
    lab.shut_down().await;
}

#[tokio::test]
async fn a_persona_that_cools_at_a_flows_later_site_does_not_run_the_flow() {
    let mut lab = Lab::start(2, 149, BROWSER_FAST).await;
    let (cooling, other) = (lab.personas[0].id, lab.personas[1].id);
    let now = jiff::Timestamp::now();
    lab.backend
        .record_outcome(
            cooling,
            PAY,
            Outcome::Forbidden,
            Some(std::time::Duration::from_hours(20)),
            now,
        )
        .await
        .unwrap();

    for _ in 0..3 {
        let report = lab.pipeline.fetch(flow(&across())).await.unwrap();
        assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
        assert_eq!(report.attempts[0].persona_id, Some(other));
    }
    // The flow's first site alone may still go to the cooling persona.
    let flows = lab.chromium.with(|sidecar| sidecar.flows.len());
    assert_eq!(flows, 3);
    lab.shut_down().await;
}

/// The forwarder's refusal of `hidden.kage.test` for every persona of the
/// lab, as the sidecar's hook of the next flow: it is recorded once the
/// attempt is under way, after the executor took its mark of the
/// forwarder's denials, and before the flow is answered (F102).
fn refuse_hidden(lab: &Lab) -> OnFlow {
    refuses(lab, false)
}

/// [`refuse_hidden`], or the refusal of that name for having no address.
fn refuses(lab: &Lab, unresolved: bool) -> OnFlow {
    let denials = std::sync::Arc::clone(lab.forwarder.denials());
    let personas: Vec<_> = lab.personas.iter().map(|persona| persona.id).collect();
    OnFlow(Box::new(move || {
        for persona in personas {
            let caller = kage_scheduler::Caller::Persona(persona);
            if unresolved {
                denials.record_unresolved(caller, HIDDEN, "hidden.kage.test has no address");
            } else {
                let reason = "hidden.kage.test resolves to 10.0.0.9, in Private";
                denials.record(caller, HIDDEN, reason);
            }
        }
    }))
}

#[tokio::test]
async fn a_flow_whose_address_the_forwarder_refused_is_ssrf_denied_at_once() {
    let mut lab = Lab::start(2, 149, BROWSER_FAST).await;
    // Under `egress.mode: direct` the forwarder refuses a name for its
    // private address; the browser sees a connection that failed, and so
    // does the flow's goto (F102).
    let hidden = "http://hidden.kage.test/admin";
    let refused_flow = || {
        flow(&json!([
            { "action": "goto", "url": site("/start") },
            { "action": "goto", "url": hidden },
        ]))
    };
    let failed_goto = json!({
        "fail": { "index": 1, "error": "proxy_failed: net::ERR_TUNNEL_CONNECTION_FAILED" },
        "final": {
            "url": hidden,
            "final_url": hidden,
            "status": null,
            "dom_html": "<html><body>the browser's own error page</body></html>",
            "error": {
                "code": "proxy_failed",
                "message": "net::ERR_TUNNEL_CONNECTION_FAILED",
                "net_error": "ERR_TUNNEL_CONNECTION_FAILED",
            },
        },
    });
    // The forwarder refuses the name while the flow runs, for whichever
    // persona runs it: when the sidecar is asked for the flow.
    let refusing = refuse_hidden(&lab);
    lab.chromium.with(|sidecar| {
        sidecar.next_flows.push_back(failed_goto.clone());
        sidecar.on_flow = Some(refusing);
    });

    let report = lab.pipeline.fetch(refused_flow()).await.unwrap();

    // The guard's outcome, at the first attempt, nothing of it kept.
    assert_eq!(report.outcome, Outcome::SsrfDenied, "{:?}", report.reason);
    assert_eq!(report.reason.as_deref(), Some("ssrf_denied"));
    assert_eq!(report.attempts.len(), 1);
    let last = report.last.as_ref().unwrap();
    assert_eq!(last.flow, None);
    assert_eq!(last.page.as_ref().unwrap().dom_html, None);
    assert!(
        last.classification
            .evidence
            .iter()
            .any(|evidence| evidence.starts_with("refused:hidden.kage.test (")),
        "{:?}",
        last.classification.evidence
    );

    // The same failure without a refusal is a failed connection, tried
    // again by another persona.
    lab.chromium
        .with(|sidecar| sidecar.next_flows.push_back(failed_goto.clone()));
    let failed = lab.pipeline.fetch(refused_flow()).await.unwrap();
    assert_eq!(failed.attempts[0].outcome, Outcome::ProviderError);
    assert_eq!(failed.attempts.len(), 2);
    lab.shut_down().await;
}

/// F53: a name with no address, as the forwarder refuses it under
/// `security.resolve_on_host`, is the guard's refusal where the request
/// asked for it, and a site that is not there where a page only led to it.
/// One refused for its address is the guard's either way.
#[tokio::test]
async fn a_name_with_no_address_is_a_refusal_only_where_the_request_itself_asked_for_it() {
    let start = site("/start");
    let hidden = format!("http://{HIDDEN}/admin");
    let gone = json!({
        "final_url": hidden, "status": null, "dom_html": null,
        "error": {
            "code": "navigation_failed", "message": "net::ERR_CONNECTION_CLOSED",
            "net_error": "ERR_CONNECTION_CLOSED",
        },
    });
    let mut led = gone.clone();
    led["documents"] = json!([start, hidden]);
    led["documents_unanswered"] = json!([1]);
    let page = |url: &str| FetchOrder::get(url::Url::parse(url).unwrap(), Priority::Sync);
    let ends = |mut at: Value| {
        at["url"] = json!(start);
        json!({ "fail": { "index": 1, "error": "navigation_failed: gone" }, "final": at })
    };
    let goes = |step: Value| flow(&json!([{ "action": "goto", "url": start }, step]));
    let click = json!({ "action": "click", "selector": "a.admin" });
    let goto = json!({ "action": "goto", "url": hidden });
    for (what, unresolved, order, answer, denied) in [
        ("a page led there", true, page(&start), led.clone(), false),
        (
            "a page led to an address",
            false,
            page(&start),
            led.clone(),
            true,
        ),
        ("the request's own", true, page(&hidden), gone.clone(), true),
        (
            "a click led there",
            true,
            goes(click.clone()),
            ends(led.clone()),
            false,
        ),
        (
            "a click led to an address",
            false,
            goes(click),
            ends(led.clone()),
            true,
        ),
        ("the flow's own goto", true, goes(goto), ends(led), true),
    ] {
        let mut lab = Lab::start(2, 149, BROWSER_FAST).await;
        let refusing = refuses(&lab, unresolved);
        let of_flow = order.flow.is_some();
        lab.chromium.with(|sidecar| {
            if of_flow {
                sidecar.next_flows.push_back(answer);
            } else {
                sidecar.next_pages.push_back(answer);
            }
            sidecar.on_flow = Some(refusing);
        });
        let report = lab.pipeline.fetch(order).await.unwrap();
        let first = report.attempts[0].outcome;
        let expected = if denied {
            Outcome::SsrfDenied
        } else {
            Outcome::ProviderError
        };
        assert_eq!(first, expected, "{what}: {:?}", report.attempts[0].reason);
        lab.shut_down().await;
    }
}

#[tokio::test]
async fn a_flow_that_a_click_sent_to_a_refused_address_is_ssrf_denied_at_once() {
    let mut lab = Lab::start(2, 149, BROWSER_FAST).await;
    // No `goto` names the address: a link of the page does. The sidecar
    // ends the flow at the click and reports the page where the tab was
    // sent (F102).
    let hidden = "http://hidden.kage.test/admin";
    let clicked = flow(&json!([
        { "action": "goto", "url": site("/start") },
        { "action": "click", "selector": "a.admin" },
    ]));
    let message = format!(
        "navigation_failed: the browser could not load {hidden}: it shows its own error page"
    );
    lab.chromium.with(|sidecar| {
        sidecar.next_flows.push_back(json!({
            "fail": { "index": 1, "error": message },
            "final": {
                "url": site("/start"),
                "final_url": hidden,
                "status": null,
                "dom_html": null,
                "error": {
                    "code": "navigation_failed",
                    "message": message,
                    "net_error": null,
                },
            },
        }));
        sidecar.on_flow = Some(refuse_hidden(&lab));
    });

    let report = lab.pipeline.fetch(clicked).await.unwrap();

    assert_eq!(report.outcome, Outcome::SsrfDenied, "{:?}", report.reason);
    assert_eq!(report.attempts.len(), 1);
    assert_eq!(report.last.as_ref().unwrap().flow, None);
    lab.shut_down().await;
}

#[tokio::test]
async fn a_click_to_a_denied_address_that_never_answered_is_the_guards_refusal() {
    // The third review of #112: the tab still shows the page before, whose
    // chain is fine, and the address the timeout would be booked to is one
    // the guard refuses. It is booked to no host.
    let mut lab = Lab::start(2, 149, BROWSER_FAST).await;
    let clicked = || {
        flow(&json!([
            { "action": "goto", "url": site("/start") },
            { "action": "click", "selector": "a.next" },
        ]))
    };
    let silent = |address: &str| {
        let message = format!("timeout: the page the tab was sent to ({address}) did not answer");
        json!({
            "fail": { "index": 1, "error": message },
            "final": {
                "url": site("/start"),
                "final_url": site("/start"),
                "unanswered_url": address,
            },
        })
    };
    let refused = "http://10.0.0.5/admin";
    lab.chromium
        .with(|sidecar| sidecar.next_flows.push_back(silent(refused)));

    let report = lab.pipeline.fetch(clicked()).await.unwrap();

    assert_eq!(report.outcome, Outcome::SsrfDenied, "{:?}", report.reason);
    assert_eq!(report.attempts.len(), 1);
    let last = report.last.as_ref().unwrap();
    assert_eq!(last.courtesy, Courtesy::NotTheSite);
    assert_eq!(last.final_url.as_deref(), Some(refused));
    assert_eq!(last.flow, None);
    assert_eq!(last.page.as_ref().unwrap().dom_html, None);
    // The refused host is no site of anybody's: nothing is kept for it.
    let there = lab.backend.facts("10.0.0.5").await.unwrap();
    assert!(there.states.is_empty(), "{:?}", there.states);
    assert_eq!(there.breaker, None);

    // An address the guard allows is a timeout, as ever.
    lab.chromium.with(|sidecar| {
        for _ in 0..4 {
            sidecar
                .next_flows
                .push_back(silent("https://pay.example/checkout"));
        }
    });
    let timed_out = lab.pipeline.fetch(clicked()).await.unwrap();
    assert_eq!(
        timed_out.outcome,
        Outcome::Timeout,
        "{:?}",
        timed_out.reason
    );
    lab.shut_down().await;
}

/// The fourth review of #112: the page a step timed out on sent the tab
/// nowhere that answered, and then to another site, which did. The timeout
/// is the silent site's, whatever page the flow ended on.
#[tokio::test]
async fn a_steps_timeout_is_the_silent_sites_though_another_site_answered_after_it() {
    const SILENT: &str = "silent.kage.test";
    let mut lab = Lab::start(1, 149, BROWSER_FAST).await;
    let silent = format!("http://{SILENT}/next");
    lab.chromium.with(|sidecar| {
        sidecar.next_flows.push_back(json!({
            "fail": {
                "index": 1,
                "error": format!("timeout: the page the tab was sent to ({silent}) did not answer"),
            },
            "final": {
                "url": site("/start"),
                "final_url": format!("http://{PAY}/later"),
                "status": 200,
                "unanswered_url": silent,
            },
        }));
    });
    let mut clicked = flow(&json!([
        { "action": "goto", "url": site("/start") },
        { "action": "click", "selector": "a.next" },
    ]));
    clicked.max_retries = Some(0);

    let report = lab.pipeline.fetch(clicked).await.unwrap();

    assert_eq!(report.outcome, Outcome::Timeout, "{:?}", report.reason);
    let persona = report.attempts[0].persona_id.unwrap();
    let there = lab.backend.facts(SILENT).await.unwrap();
    assert_eq!(there.states[&persona].last_outcome, Some(Outcome::Timeout));
    // The site that answered is told of no timeout, nor is the shop.
    for (name, facts) in [
        (PAY, lab.backend.facts(PAY).await.unwrap()),
        (SITE, lab.backend.facts(SITE).await.unwrap()),
    ] {
        assert_ne!(
            facts
                .states
                .get(&persona)
                .and_then(|state| state.last_outcome),
            Some(Outcome::Timeout),
            "{name}"
        );
    }
    lab.shut_down().await;
}

/// The fourth review of #112: under `security.resolve_on_host` the address
/// that never answered is held to the standard of the chain's hops, its
/// name judged by its addresses; without the setting the proxy resolves.
#[tokio::test]
async fn with_resolve_on_host_an_address_that_never_answered_is_judged_by_its_addresses() {
    let hidden = format!("http://{HIDDEN}/admin");
    for resolve in [true, false] {
        let mut lab = Box::pin(Lab::start_with(1, 149, BROWSER_FAST, |config| {
            config.security.resolve_on_host = resolve;
        }))
        .await;
        lab.chromium.with(|sidecar| {
            sidecar.next_flows.push_back(json!({
                "fail": {
                    "index": 1,
                    "error": format!("timeout: the page the tab was sent to ({hidden}) did not answer"),
                },
                "final": {
                    "url": site("/start"),
                    "final_url": site("/start"),
                    "unanswered_url": hidden,
                },
            }));
        });
        let mut clicked = flow(&json!([
            { "action": "goto", "url": site("/start") },
            { "action": "click", "selector": "a.admin" },
        ]));
        clicked.max_retries = Some(0);

        let report = lab.pipeline.fetch(clicked).await.unwrap();

        let there = lab.backend.facts(HIDDEN).await.unwrap();
        if resolve {
            assert_eq!(report.outcome, Outcome::SsrfDenied, "{:?}", report.reason);
            let evidence = &report.last.as_ref().unwrap().classification.evidence;
            assert!(
                evidence.iter().any(|seen| seen.contains("10.0.0.9")),
                "{evidence:?}"
            );
            assert!(there.states.is_empty(), "{:?}", there.states);
        } else {
            assert_eq!(report.outcome, Outcome::Timeout, "{:?}", report.reason);
            assert!(!there.states.is_empty());
        }
        lab.shut_down().await;
    }
}

/// F57 (QA round two, ssrf-01): under `security.resolve_on_host` every page
/// a flow reached is judged by its addresses after the fact, as a
/// navigation's chain is: a click that took the tab to a name of the
/// operator's network is `ssrf_denied`, nothing of the flow kept, even when
/// the page came back.
#[tokio::test]
async fn with_resolve_on_host_a_flows_pages_are_judged_by_their_addresses() {
    let mut lab = Box::pin(Lab::start_with(2, 149, BROWSER_FAST, |config| {
        config.security.resolve_on_host = true;
    }))
    .await;
    let hidden = format!("http://{HIDDEN}/admin");
    let clicked = flow(&json!([
        { "action": "goto", "url": site("/start") },
        { "action": "click", "selector": "a.admin" },
    ]));
    lab.chromium.with(|sidecar| {
        sidecar.next_flows.push_back(json!({
            "final": {
                "final_url": hidden,
                "status": 200,
                "dom_html": "<html><body>INTERNAL</body></html>",
            },
        }));
    });

    let report = lab.pipeline.fetch(clicked).await.unwrap();

    assert_eq!(report.outcome, Outcome::SsrfDenied, "{:?}", report.reason);
    assert_eq!(report.attempts.len(), 1);
    let last = report.last.as_ref().unwrap();
    assert_eq!(last.flow, None);
    assert_eq!(last.page.as_ref().unwrap().dom_html, None);
    assert_eq!(last.final_url.as_deref(), Some(hidden.as_str()));
    assert!(
        last.classification
            .evidence
            .iter()
            .any(|seen| seen.contains(&hidden) && seen.contains("10.0.0.9")),
        "{:?}",
        last.classification.evidence
    );
    lab.shut_down().await;
}

/// Waits until the lab's sidecar was asked for `count` flows.
async fn flows_asked(lab: &Lab, count: usize) {
    for _ in 0..200 {
        if lab.chromium.with(|sidecar| sidecar.flows.len()) >= count {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("the sidecar was not asked for {count} flows");
}

#[tokio::test]
async fn a_flows_cancel_cuts_the_flow_under_way_and_a_stop_of_the_server_does_not() {
    // F175 (pool-04): a flow's job that was cancelled ran on to its last
    // step and ended `succeeded`. Its cancel now cuts the flow: the
    // sidecar sees its caller hang up and stops before its next step, and
    // the fetch stops with the cut attempt in its record.
    let mut lab = Lab::start(2, 149, BROWSER_FAST).await;
    lab.chromium
        .with(|sidecar| sidecar.flow_delay = Some(std::time::Duration::from_secs(20)));
    let (stop, stopping) = tokio::sync::watch::channel(false);
    let (cancel, cancelled) = tokio::sync::watch::channel(false);
    let id = RequestId::new();
    let running = {
        let pipeline = lab.pipeline.clone();
        let order = flow(&across());
        tokio::spawn(async move {
            pipeline
                .fetch_flow_for_job(id, order, None, stopping, cancelled)
                .await
        })
    };
    flows_asked(&lab, 1).await;
    let cut_at = std::time::Instant::now();
    stop.send_replace(true);
    cancel.send_replace(true);
    let fetched = running.await.unwrap().unwrap();
    assert!(matches!(fetched, JobFetch::Stopped), "{fetched:?}");
    assert!(cut_at.elapsed() < std::time::Duration::from_secs(5));
    let attempts = lab.store().attempts().list_for_request(id).await.unwrap();
    let [attempt] = attempts.as_slice() else {
        panic!("one attempt, not {attempts:?}");
    };
    assert_eq!(attempt.outcome, Outcome::ProviderError);
    assert_eq!(attempt.reason.as_deref(), Some("cancelled"));
    // Nothing was concluded: the job ends the request with its items.
    assert!(
        lab.store()
            .results()
            .get_by_request(id)
            .await
            .unwrap()
            .is_none()
    );

    // A server that stops says `stop` only: the flow under way ends as
    // the sidecar ends it.
    lab.chromium
        .with(|sidecar| sidecar.flow_delay = Some(std::time::Duration::from_secs(2)));
    let (stop, stopping) = tokio::sync::watch::channel(false);
    let (_cancel, cancelled) = tokio::sync::watch::channel(false);
    let id = RequestId::new();
    let running = {
        let pipeline = lab.pipeline.clone();
        let order = flow(&across());
        tokio::spawn(async move {
            pipeline
                .fetch_flow_for_job(id, order, None, stopping, cancelled)
                .await
        })
    };
    flows_asked(&lab, 2).await;
    stop.send_replace(true);
    match running.await.unwrap().unwrap() {
        JobFetch::Finished(report) => {
            assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
        }
        other => panic!("the flow was not finished: {other:?}"),
    }
    lab.shut_down().await;
}

/// QA round three, flows-01: a flow's cancel hangs up on the sidecar, which
/// finishes the step under way on the persona's context (F175). The job
/// ends at once, but the persona is given no other work until that context
/// runs nothing again: the next request for it waits and is made, where it
/// was refused `context_busy` and booked as a failed attempt.
#[tokio::test]
async fn after_a_flows_cancel_its_persona_waits_for_the_step_under_way() {
    let mut lab = Lab::start(1, 149, BROWSER_FAST).await;
    let step = std::time::Duration::from_secs(6);
    lab.chromium.with(|sidecar| sidecar.flow_delay = Some(step));
    let (_stop, stopping) = tokio::sync::watch::channel(false);
    let (cancel, cancelled) = tokio::sync::watch::channel(false);
    let id = RequestId::new();
    let running = {
        let pipeline = lab.pipeline.clone();
        let order = flow(&across());
        tokio::spawn(async move {
            pipeline
                .fetch_flow_for_job(id, order, None, stopping, cancelled)
                .await
        })
    };
    flows_asked(&lab, 1).await;
    let asked_at = std::time::Instant::now();
    cancel.send_replace(true);
    let fetched = running.await.unwrap().unwrap();
    assert!(matches!(fetched, JobFetch::Stopped), "{fetched:?}");
    assert!(asked_at.elapsed() < std::time::Duration::from_secs(3));

    // At once a page for the one persona there is.
    let page = lab
        .pipeline
        .fetch(FetchOrder {
            level: Level::Human,
            max_retries: Some(0),
            ..FetchOrder::get(Lab::url("/after"), Priority::Sync)
        })
        .await
        .unwrap();
    assert_eq!(page.outcome, Outcome::Ok, "{:?}", page.reason);
    assert_eq!(page.attempts.len(), 1);
    assert!(asked_at.elapsed() + std::time::Duration::from_secs(1) >= step);
    // Only Kage's own look at the context met it busy, never the page.
    let refused = lab.chromium.with(|sidecar| sidecar.refused_busy.clone());
    assert_ne!(refused, Vec::<String>::new());
    assert!(
        refused
            .iter()
            .all(|operation| operation == "POST state/export"),
        "{refused:?}"
    );
    lab.shut_down().await;
}

/// #78's review: the wait after a cut is counted from the cut, not from
/// the attempt's start. A flow that first waited out a busy context and was
/// cancelled once asked kept its persona only for what was left of the
/// attempt's time, and the persona went back while its step still ran. The
/// wait ends at its bound, the attempt's time and the browser's grace (20 s)
/// after the cut, when the step runs on past it.
#[tokio::test]
async fn the_wait_after_a_cut_runs_its_whole_bound_from_the_cut() {
    let mut lab = Lab::start(1, 149, BROWSER_FAST).await;
    let first = lab
        .pipeline
        .fetch(FetchOrder {
            level: Level::Human,
            ..FetchOrder::get(Lab::url("/first"), Priority::Sync)
        })
        .await
        .unwrap();
    assert_eq!(first.outcome, Outcome::Ok, "{:?}", first.reason);
    // The context runs something else for 6 s when the flow asks, and the
    // flow's step then runs for longer than any bound.
    let before = std::time::Duration::from_secs(6);
    lab.chromium.with(|sidecar| {
        let now = std::time::Instant::now();
        let contexts: Vec<String> = sidecar
            .contexts
            .values()
            .map(|(context, _)| context.clone())
            .collect();
        for context in contexts {
            sidecar.busy_until.insert(context, now + before);
        }
        sidecar.flow_delay = Some(std::time::Duration::from_secs(34));
    });
    let timeout = std::time::Duration::from_secs(8);
    let (_stop, stopping) = tokio::sync::watch::channel(false);
    let (cancel, cancelled) = tokio::sync::watch::channel(false);
    let id = RequestId::new();
    let running = {
        let pipeline = lab.pipeline.clone();
        let order = FetchOrder {
            timeout: Some(timeout),
            ..flow(&across())
        };
        tokio::spawn(async move {
            pipeline
                .fetch_flow_for_job(id, order, None, stopping, cancelled)
                .await
        })
    };
    flows_asked(&lab, 1).await;
    let cut = jiff::Timestamp::now();
    cancel.send_replace(true);
    let fetched = running.await.unwrap().unwrap();
    assert!(matches!(fetched, JobFetch::Stopped), "{fetched:?}");

    // The next page has the persona once the wait ran out: the attempt's
    // 8 s and the grace's 20 s after the cut (counted from the attempt's
    // start, 6 s of it were gone), not when the step ended (34 s).
    let page = lab
        .pipeline
        .fetch(FetchOrder {
            level: Level::Human,
            max_retries: Some(0),
            timeout: Some(std::time::Duration::from_secs(1)),
            ..FetchOrder::get(Lab::url("/after"), Priority::Sync)
        })
        .await
        .unwrap();
    let started = page.attempts[0].started_at - cut;
    assert!(
        started >= jiff::SignedDuration::from_secs(27)
            && started <= jiff::SignedDuration::from_secs(32),
        "{started:?}"
    );
    lab.shut_down().await;
}

/// #76's review: a sidecar that cannot say what the context of a cut flow
/// runs (it fails, or is gone) ends the wait: the persona is not held for
/// what nobody can tell, and its next page goes to the sidecar as any.
#[tokio::test]
async fn the_wait_after_a_cut_ends_when_the_sidecar_cannot_say() {
    let mut lab = Lab::start(1, 149, BROWSER_FAST).await;
    lab.chromium
        .with(|sidecar| sidecar.flow_delay = Some(std::time::Duration::from_secs(30)));
    let (_stop, stopping) = tokio::sync::watch::channel(false);
    let (cancel, cancelled) = tokio::sync::watch::channel(false);
    let id = RequestId::new();
    let running = {
        let pipeline = lab.pipeline.clone();
        let order = flow(&across());
        tokio::spawn(async move {
            pipeline
                .fetch_flow_for_job(id, order, None, stopping, cancelled)
                .await
        })
    };
    flows_asked(&lab, 1).await;
    let cut = jiff::Timestamp::now();
    cancel.send_replace(true);
    let fetched = running.await.unwrap().unwrap();
    assert!(matches!(fetched, JobFetch::Stopped), "{fetched:?}");
    // Kage looks at the busy context once a second, then the sidecar
    // fails: one look fails and there is no other.
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    assert!(!lab.chromium.with(|sidecar| sidecar.refused_busy.is_empty()));
    lab.chromium.with(|sidecar| sidecar.failing = true);
    tokio::time::sleep(std::time::Duration::from_secs(4)).await;
    let failed = lab.chromium.with(|sidecar| sidecar.failed.clone());
    assert_eq!(failed, ["POST state/export"]);

    // The sidecar answers again: the next page has the persona at once.
    lab.chromium.with(|sidecar| {
        sidecar.failing = false;
        sidecar.busy_until.clear();
    });
    let page = lab
        .pipeline
        .fetch(FetchOrder {
            level: Level::Human,
            max_retries: Some(0),
            ..FetchOrder::get(Lab::url("/after"), Priority::Sync)
        })
        .await
        .unwrap();
    assert_eq!(page.outcome, Outcome::Ok, "{:?}", page.reason);
    assert!(page.attempts[0].started_at - cut < jiff::SignedDuration::from_secs(12));
    lab.shut_down().await;
}

/// Asks the lab's forwarder for a tunnel to the site under `credential`;
/// the head of the answer.
async fn tunnel_with(lab: &Lab, credential: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut stream = tokio::net::TcpStream::connect(lab.forwarder.local_addr())
        .await
        .unwrap();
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
        match tokio::time::timeout(std::time::Duration::from_secs(3), stream.read(&mut chunk)).await
        {
            Ok(Ok(read)) if read > 0 => answer.extend_from_slice(&chunk[..read]),
            _ => break,
        }
    }
    String::from_utf8_lossy(&answer).into_owned()
}

/// F241, review of #114: after a restart the server takes up the context a
/// killed server left open in its sidecar (the same parameters), still
/// running the killed server's operation. Until that operation ends the
/// context is the killed server's: the forwarder relays nothing of the
/// persona's browser, whatever this process hands the persona's http
/// client meanwhile, and the attempt waits for the context as for any busy
/// one. Once it is free the context is this process's, and so is the
/// browser's traffic.
#[tokio::test]
async fn a_context_a_killed_server_left_running_is_not_relayed_until_it_is_free() {
    let mut lab = Lab::start(1, 149, BROWSER_FAST).await;
    let persona = lab.personas[0].clone();
    // The context as the killed server opened it: what this one opens it
    // with too, so the sidecar hands it over.
    let (_, endpoint) = lab
        .manager
        .egress(&persona, kage_persona::Via::Browser)
        .await
        .unwrap();
    let opened =
        serde_json::to_value(kage_persona::sidecar::open_request(&persona, &endpoint).unwrap())
            .unwrap();
    let context = uuid::Uuid::now_v7().to_string();
    let busy = std::time::Duration::from_secs(4);
    let since = std::time::Instant::now();
    lab.chromium.with(|sidecar| {
        sidecar
            .contexts
            .insert(persona.id.to_string(), (context.clone(), opened));
        sidecar.busy_until.insert(context.clone(), since + busy);
    });
    let browser = common::proxy::basic(endpoint.username.expose(), endpoint.password.expose());

    let fetching = lab.pipeline.fetch(FetchOrder {
        level: Level::Human,
        max_retries: Some(0),
        ..FetchOrder::get(Lab::url("/after-the-restart"), Priority::Sync)
    });
    let meanwhile = async {
        // The attempt took the context up and found it busy.
        until(std::time::Duration::from_secs(10), || {
            !lab.chromium.with(|sidecar| sidecar.refused_busy.is_empty())
        })
        .await;
        assert_eq!(
            tunnel_with(&lab, &browser).await.split("\r\n").next(),
            Some("HTTP/1.1 403 Forbidden")
        );
        // An http client of the persona is relayed; its browser still not.
        let (_, http) = lab
            .manager
            .egress(&persona, kage_persona::Via::Http)
            .await
            .unwrap();
        let http = common::proxy::basic(http.username.expose(), http.password.expose());
        assert!(tunnel_with(&lab, &http).await.starts_with("HTTP/1.1 200 "));
        assert!(
            tunnel_with(&lab, &browser)
                .await
                .starts_with("HTTP/1.1 403 ")
        );
        assert!(
            since.elapsed() < busy,
            "the checks ran while the context was busy"
        );
    };
    let (page, ()) = tokio::join!(fetching, meanwhile);
    let page = page.unwrap();
    assert_eq!(page.outcome, Outcome::Ok, "{:?}", page.reason);
    assert_eq!(page.attempts.len(), 1);
    assert!(since.elapsed() >= busy);
    // The attempt's navigation ran on the context it took up.
    let navigated = lab.chromium.with(|sidecar| sidecar.navigated.len());
    assert_eq!(navigated, 1);
    // The context is this process's now: its browser is relayed.
    assert!(
        tunnel_with(&lab, &browser)
            .await
            .starts_with("HTTP/1.1 200 ")
    );
    lab.shut_down().await;
}

/// F674: the forwarder relays a persona that an operator retired, for the
/// page it reads. An attempt that was still waiting for its browser reads
/// none, and starts none now.
#[tokio::test]
async fn a_persona_retired_while_its_browser_is_waited_for_starts_no_page() {
    Box::pin(no_page_after(async |lab, id| {
        let gone = lab.manager.retire(id, "operator").await;
        assert!(!gone.unwrap().is_live());
    }))
    .await;
}

/// F682: so with one that cools until a self-test passes, which the forwarder
/// relays for that test.
#[tokio::test]
async fn a_persona_that_cools_while_its_browser_is_waited_for_starts_no_page() {
    Box::pin(no_page_after(async |lab, id| {
        let cools = |persona: &mut kage_core::domain::Persona| {
            persona.state = kage_core::domain::PersonaState::Cooling;
            persona.cooling_reason = Some(kage_core::domain::CoolingReason::SelftestFailed);
        };
        let personas = lab.store().personas();
        personas.modify(id, cools).await.unwrap().unwrap();
    }))
    .await;
}

/// An attempt waits for its persona's browser, `change` is made to the
/// persona, and the browser is free: nothing is asked of it.
async fn no_page_after(change: impl AsyncFnOnce(&Lab, kage_core::ids::PersonaId)) {
    let mut lab = Lab::start(1, 149, BROWSER_FAST).await;
    let persona = lab.personas[0].clone();
    // A killed server left its context, busy.
    let (_, endpoint) = lab
        .manager
        .egress(&persona, kage_persona::Via::Browser)
        .await
        .unwrap();
    let opened =
        serde_json::to_value(kage_persona::sidecar::open_request(&persona, &endpoint).unwrap())
            .unwrap();
    let context = uuid::Uuid::now_v7().to_string();
    lab.chromium.with(|sidecar| {
        sidecar
            .contexts
            .insert(persona.id.to_string(), (context.clone(), opened));
        let long = std::time::Instant::now() + std::time::Duration::from_secs(60);
        sidecar.busy_until.insert(context.clone(), long);
    });

    let fetching = lab.pipeline.fetch(FetchOrder {
        level: Level::Human,
        max_retries: Some(0),
        ..FetchOrder::get(Lab::url("/late"), Priority::Sync)
    });
    let meanwhile = async {
        until(std::time::Duration::from_secs(10), || {
            !lab.chromium.with(|sidecar| sidecar.refused_busy.is_empty())
        })
        .await;
        change(&lab, persona.id).await;
        lab.chromium.with(|sidecar| sidecar.busy_until.clear());
    };
    let (page, ()) = tokio::join!(fetching, meanwhile);
    let page = page.unwrap();
    assert_eq!(page.attempts[0].reason.as_deref(), Some("persona_gone"));
    assert_eq!(lab.chromium.with(|sidecar| sidecar.navigated.len()), 0);
    lab.shut_down().await;
}

/// Waits until `done`, at most `within`: a regression fails, and never
/// hangs.
async fn until(within: std::time::Duration, done: impl Fn() -> bool) {
    tokio::time::timeout(within, async {
        while !done() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("waited in vain");
}

/// F241, review of #114: a sidecar that cannot say what a taken-up context
/// runs (it fails, or the busy browser starves it) does not make the
/// context this process's, whose ownership is for the process's life. The
/// attempt asks again until its bound and gives up `context_busy`, having
/// asked the site for nothing, and the browser is relayed nothing all
/// along. Once the sidecar says the context runs nothing, the next attempt
/// owns it and the page is made.
#[tokio::test]
async fn a_context_whose_sidecar_cannot_say_what_it_runs_is_not_relayed() {
    let mut lab = Lab::start(1, 149, BROWSER_FAST).await;
    let persona = lab.personas[0].clone();
    let (_, endpoint) = lab
        .manager
        .egress(&persona, kage_persona::Via::Browser)
        .await
        .unwrap();
    let opened =
        serde_json::to_value(kage_persona::sidecar::open_request(&persona, &endpoint).unwrap())
            .unwrap();
    let context = uuid::Uuid::now_v7().to_string();
    lab.chromium.with(|sidecar| {
        sidecar
            .contexts
            .insert(persona.id.to_string(), (context.clone(), opened));
        sidecar.failing = true;
    });
    let browser = common::proxy::basic(endpoint.username.expose(), endpoint.password.expose());
    let before = lab.chromium.with(|sidecar| sidecar.opened.len());

    let fetching = lab.pipeline.fetch(FetchOrder {
        level: Level::Human,
        max_retries: Some(0),
        timeout: Some(std::time::Duration::from_secs(1)),
        ..FetchOrder::get(Lab::url("/unknown"), Priority::Sync)
    });
    let meanwhile = async {
        // The probes of the context fail.
        until(std::time::Duration::from_secs(10), || {
            lab.chromium.with(|sidecar| sidecar.failed.len() >= 2)
        })
        .await;
        assert!(
            tunnel_with(&lab, &browser)
                .await
                .starts_with("HTTP/1.1 403 ")
        );
        // The first attempt gives up at its bound (its timeout and the
        // browser's grace) and the next one takes the context up again.
        until(std::time::Duration::from_secs(40), || {
            lab.chromium
                .with(|sidecar| sidecar.opened.len() >= before + 2)
        })
        .await;
        assert!(
            tunnel_with(&lab, &browser)
                .await
                .starts_with("HTTP/1.1 403 ")
        );
        let asked = lab.chromium.with(|sidecar| {
            (
                sidecar.navigated.len(),
                sidecar
                    .failed
                    .iter()
                    .all(|asked| asked == "POST state/export"),
            )
        });
        assert_eq!(asked, (0, true));
        lab.chromium.with(|sidecar| sidecar.failing = false);
    };
    let (page, ()) = tokio::join!(fetching, meanwhile);
    let page = page.unwrap();
    assert_eq!(page.outcome, Outcome::Ok, "{:?}", page.reason);
    assert_eq!(page.attempts.len(), 2);
    assert_eq!(page.attempts[0].outcome, Outcome::ProviderError);
    assert_eq!(lab.chromium.with(|sidecar| sidecar.navigated.len()), 1);
    assert!(
        tunnel_with(&lab, &browser)
            .await
            .starts_with("HTTP/1.1 200 ")
    );
    lab.shut_down().await;
}

/// Review of #114: a sidecar that does not answer the probe of a taken-up
/// context (a busy browser starves its event loop) keeps the attempt no
/// longer than its bound: each probe is cut at what is left of it, and
/// the attempt gives up `context_busy` in its time (the attempt's timeout
/// and the browser's grace, after the first probe's 5 s) where one probe
/// alone waited up to the sidecar client's own timeout. Nothing of the
/// browser is relayed meanwhile.
#[tokio::test]
async fn a_probe_the_sidecar_does_not_answer_keeps_the_attempt_no_longer_than_its_bound() {
    let mut lab = Lab::start(1, 149, BROWSER_FAST).await;
    let persona = lab.personas[0].clone();
    let (_, endpoint) = lab
        .manager
        .egress(&persona, kage_persona::Via::Browser)
        .await
        .unwrap();
    let opened =
        serde_json::to_value(kage_persona::sidecar::open_request(&persona, &endpoint).unwrap())
            .unwrap();
    let context = uuid::Uuid::now_v7().to_string();
    lab.chromium.with(|sidecar| {
        sidecar
            .contexts
            .insert(persona.id.to_string(), (context.clone(), opened));
        sidecar.stalled = true;
    });
    let browser = common::proxy::basic(endpoint.username.expose(), endpoint.password.expose());
    let before = lab.chromium.with(|sidecar| sidecar.opened.len());

    let fetching = lab.pipeline.fetch(FetchOrder {
        level: Level::Human,
        max_retries: Some(0),
        timeout: Some(std::time::Duration::from_secs(1)),
        ..FetchOrder::get(Lab::url("/stalled"), Priority::Sync)
    });
    let meanwhile = async {
        until(std::time::Duration::from_secs(10), || {
            lab.chromium.with(|sidecar| sidecar.opened.len() > before)
        })
        .await;
        let took_up = std::time::Instant::now();
        until(std::time::Duration::from_secs(10), || {
            lab.chromium.with(|sidecar| sidecar.stalled_asks >= 2)
        })
        .await;
        assert!(
            tunnel_with(&lab, &browser)
                .await
                .starts_with("HTTP/1.1 403 ")
        );
        // The attempt gives up within 5 s + 1 s + 20 s, and the next one
        // takes the context up again.
        until(std::time::Duration::from_secs(40), || {
            lab.chromium
                .with(|sidecar| sidecar.opened.len() >= before + 2)
        })
        .await;
        let gave_up = took_up.elapsed();
        assert!(gave_up < std::time::Duration::from_secs(32), "{gave_up:?}");
        assert!(
            tunnel_with(&lab, &browser)
                .await
                .starts_with("HTTP/1.1 403 ")
        );
        assert_eq!(lab.chromium.with(|sidecar| sidecar.navigated.len()), 0);
        lab.chromium.with(|sidecar| sidecar.stalled = false);
    };
    let (page, ()) = tokio::join!(fetching, meanwhile);
    let page = page.unwrap();
    assert_eq!(page.outcome, Outcome::Ok, "{:?}", page.reason);
    assert_eq!(page.attempts.len(), 2);
    assert_eq!(page.attempts[0].outcome, Outcome::ProviderError);
    assert_eq!(lab.chromium.with(|sidecar| sidecar.navigated.len()), 1);
    lab.shut_down().await;
}

/// QA round three, flows-01 and lock-01: a context that runs an operation
/// Kage did not wait for (a server that was killed left it, or a cut whose
/// wait ran out) is waited for by the attempt that meets it, and the page
/// is asked for once it is free.
#[tokio::test]
async fn an_attempt_that_meets_a_busy_context_waits_for_it() {
    let mut lab = Lab::start(1, 149, BROWSER_FAST).await;
    let first = lab
        .pipeline
        .fetch(FetchOrder {
            level: Level::Human,
            ..FetchOrder::get(Lab::url("/first"), Priority::Sync)
        })
        .await
        .unwrap();
    assert_eq!(first.outcome, Outcome::Ok, "{:?}", first.reason);
    let busy = std::time::Duration::from_secs(4);
    let since = std::time::Instant::now();
    lab.chromium.with(|sidecar| {
        let contexts: Vec<String> = sidecar
            .contexts
            .values()
            .map(|(context, _)| context.clone())
            .collect();
        for context in contexts {
            sidecar.busy_until.insert(context, since + busy);
        }
    });
    let page = lab
        .pipeline
        .fetch(FetchOrder {
            level: Level::Human,
            max_retries: Some(0),
            ..FetchOrder::get(Lab::url("/second"), Priority::Sync)
        })
        .await
        .unwrap();
    assert_eq!(page.outcome, Outcome::Ok, "{:?}", page.reason);
    assert_eq!(page.attempts.len(), 1);
    assert!(since.elapsed() >= busy);
    let refused = lab.chromium.with(|sidecar| sidecar.refused_busy.clone());
    assert_eq!(refused.first().map(String::as_str), Some("POST navigate"));
    assert!(
        refused[1..]
            .iter()
            .all(|operation| operation == "POST state/export"),
        "{refused:?}"
    );
    lab.shut_down().await;
}

/// F266: an open the sidecar refuses because the browser the persona had
/// before still closes asked the site nothing: it spends no retry (the
/// request has none here), and the persona takes the next attempt.
#[tokio::test]
async fn an_open_refused_while_the_old_browser_closes_costs_no_attempt() {
    let mut lab = Lab::start(1, 149, BROWSER_FAST).await;
    lab.chromium.with(|sidecar| sidecar.closing = 2);
    let page = lab
        .pipeline
        .fetch(FetchOrder {
            level: Level::Human,
            max_retries: Some(0),
            ..FetchOrder::get(Lab::url("/after"), Priority::Sync)
        })
        .await
        .unwrap();
    assert_eq!(page.outcome, Outcome::Ok, "{:?}", page.reason);
    let reasons: Vec<Option<&str>> = page
        .attempts
        .iter()
        .map(|attempt| attempt.reason.as_deref())
        .collect();
    assert_eq!(reasons, [Some("context_busy"), Some("context_busy"), None]);
    let navigated = lab.chromium.with(|sidecar| sidecar.navigated.len());
    assert_eq!(navigated, 1);
    lab.shut_down().await;
}
