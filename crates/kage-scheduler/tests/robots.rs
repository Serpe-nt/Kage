//! `robots.txt` on the way of a fetch (spec §14), with a scripted executor
//! on a paused clock: nobody asks unless the site's policy says so; where
//! it does, a scout asks and the reader never; what the file says is
//! reported, and kept to only where the policy enforces it.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

mod common;
#[path = "common/counted.rs"]
mod counted;

use std::time::Duration;

use chrono::Duration as Span;
use common::{DEFAULT_DOMAINS, World, blocked, file, id, page_with, server_error};
use kage_browser::contract::FlowAction;
use kage_core::domain::{Header, Level, Render, RobotsVerdict, Timing};
use kage_core::ids::{ApiKeyId, PersonaId, ProxyId, RequestId};
use kage_core::outcome::Outcome;
use kage_core::schedule::planner::Refusal;
use kage_core::schedule::politeness::Courtesy;
use kage_core::schedule::queue::Priority;
use kage_http::Fetched;
use kage_scheduler::{
    Arrival, AttemptOutput, Backend as _, FetchOrder, FetchReport, FlowPlan, JobFetch, Peek,
    PlainRoute, ROBOTS_NO_SCOUT, ROBOTS_UNAVAILABLE, RobotsRead, RobotsWish,
    SESSION_PERSONA_CONFLICT, ScoutNeed, Stop,
};
use tokio::sync::watch;
use url::Url;

/// One site whose file is enforced, one whose file is reported, and every
/// other site left alone.
const SITES: &str = "defaults: { pacing: fast, active_hours: ignore }\n\
                     domains:\n  enforced.example: { robots: enforce }\n  \
                     reported.example: { robots: report }\n";

/// The same, with a host of the first site whose pages may be read without
/// its file.
const HOSTS: &str = "defaults: { pacing: fast, active_hours: ignore }\n\
                     domains:\n  enforced.example: { robots: enforce }\n  \
                     free.enforced.example: { robots: ignore }\n  \
                     reported.example: { robots: report }\n";

/// A file that closes one directory and asks for half a minute between
/// two pages.
const RULES: &str = "User-agent: *\nDisallow: /private\nCrawl-delay: 30\n\
                     Sitemap: https://enforced.example/map.xml\n";

fn get(url: &str) -> FetchOrder {
    FetchOrder {
        level: Level::Human,
        ..FetchOrder::get(Url::parse(url).unwrap(), Priority::Sync)
    }
}

/// Every `robots.txt` that is asked for is answered with what `answer`
/// makes of its address.
fn robots_txt(world: &World, answer: impl Fn(&str) -> AttemptOutput + Send + 'static) {
    world
        .script
        .when(move |job| (job.url.path() == "/robots.txt").then(|| answer(job.url.as_str())));
}

/// An address and who asked for it.
type Ask = (String, PersonaId);

/// The attempts asked for so far that were for a `robots.txt`, and those
/// that were for a page: who asked for each.
fn asked(world: &World) -> (Vec<Ask>, Vec<Ask>) {
    world
        .script
        .seen()
        .into_iter()
        .map(|seen| (seen.job.url.to_string(), seen.job.persona.id))
        .partition(|(url, _)| url.ends_with("/robots.txt"))
}

fn allowed(crawl_delay: Option<f64>) -> RobotsVerdict {
    RobotsVerdict {
        fetched: true,
        allowed: true,
        matched_rule: None,
        crawl_delay,
        url: None,
    }
}

const UNASKED: RobotsVerdict = RobotsVerdict {
    fetched: false,
    allowed: true,
    matched_rule: None,
    crawl_delay: None,
    url: None,
};

/// A file kept as unreachable: not the file's verdict, and never `allowed`
/// (QA round three's level0-04).
const UNREACHABLE: RobotsVerdict = RobotsVerdict {
    fetched: false,
    allowed: false,
    matched_rule: None,
    crawl_delay: None,
    url: None,
};

fn never() -> (watch::Sender<bool>, Stop) {
    watch::channel(false)
}

fn finished(fetch: JobFetch) -> FetchReport {
    match fetch {
        JobFetch::Finished(report) => *report,
        other => panic!("the fetch did not finish: {other:?}"),
    }
}

#[tokio::test(start_paused = true)]
async fn nobody_asks_for_a_robots_txt_unless_the_sites_policy_says_so() {
    let mut world = World::new(3, DEFAULT_DOMAINS);
    robots_txt(&world, |url| file(url, 200, "User-agent: *\nDisallow: /\n"));

    for path in ["/", "/a", "/private/b"] {
        let report = world
            .pipeline
            .fetch(get(&format!("https://quiet.example{path}")))
            .await
            .unwrap();
        assert_eq!(report.outcome, Outcome::Ok);
        // Nothing was asked for and nothing is known: the result says so.
        assert_eq!(report.robots, Some(UNASKED));
    }
    let (files, pages) = asked(&world);
    assert_eq!(files, []);
    assert_eq!(pages.len(), 3);
    assert!(
        world
            .backend
            .robots_entry("https://quiet.example")
            .is_none()
    );
    assert_eq!(world.backend.scout_of("quiet.example"), None);
    assert!(
        world
            .backend
            .records()
            .iter()
            .all(|record| record.robots == Some(UNASKED))
    );
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn where_a_file_is_enforced_a_scout_asks_first_and_the_reader_never() {
    let mut world = World::new(4, SITES);
    robots_txt(&world, |url| file(url, 200, RULES));

    let first = world
        .pipeline
        .fetch(get("https://enforced.example/a"))
        .await
        .unwrap();
    assert_eq!(first.outcome, Outcome::Ok);
    assert_eq!(first.robots, Some(allowed(Some(30.0))));

    // The file was asked for before the page, by another persona, as a
    // person who typed its address into a browser, once.
    let seen = world.script.seen();
    assert_eq!(
        world.script.urls(),
        [
            "https://enforced.example/robots.txt",
            "https://enforced.example/a"
        ]
    );
    let scouting = &seen[0].job;
    let scout = scouting.persona.id;
    assert_eq!(scouting.render, Render::Browser);
    assert_eq!(scouting.arrival, Some(Arrival::Typed));
    assert!(scouting.capture.raw);
    assert_eq!(scouting.max_body_bytes, Some(512 * 1024));
    assert_eq!(scouting.n, 1);
    assert_ne!(seen[1].job.persona.id, scout);
    assert_eq!(world.backend.scout_of("enforced.example"), Some(scout));

    // What it brought back is kept for about a day, and its own request is
    // Kage's, with no verdict about itself.
    let entry = world
        .backend
        .robots_entry("https://enforced.example")
        .unwrap();
    assert_eq!(entry.site, "enforced.example");
    assert_eq!(entry.body.as_deref(), Some(RULES));
    assert_eq!((entry.status, entry.unreachable), (Some(200), false));
    let keep = entry.expires_at - entry.fetched_at;
    assert!(
        keep >= Span::minutes(1296) && keep < Span::minutes(1584),
        "{keep}"
    );
    let requests = world.backend.requests();
    let own = requests
        .iter()
        .find(|request| request.url == "https://enforced.example/robots.txt")
        .unwrap();
    assert_eq!((own.api_key_id, own.job_id), (None, None));
    assert_eq!(own.spec["robots"], true);
    let records = world.backend.records();
    let own_result = records
        .iter()
        .find(|record| record.request_id == own.id)
        .unwrap();
    assert_eq!(own_result.robots, None);

    // What the file disallows is not asked for: no persona, no attempt,
    // and the result names the rule.
    let denied = world
        .pipeline
        .fetch(get("https://enforced.example/private/ledger"))
        .await
        .unwrap();
    assert_eq!(denied.outcome, Outcome::RobotsDenied);
    assert_eq!((denied.reason.as_deref(), denied.retry_at), (None, None));
    assert!(denied.attempts.is_empty() && denied.persona.is_none());
    assert_eq!(
        denied.robots,
        Some(RobotsVerdict {
            fetched: true,
            allowed: false,
            matched_rule: Some("Disallow: /private".to_owned()),
            crawl_delay: Some(30.0),
            url: None,
        })
    );
    assert_eq!(world.script.seen().len(), 2);

    // Every later page of the origin is judged by the file that is kept:
    // one request for it, however many pages, and the scout reads none.
    for number in 0..6 {
        let report = world
            .pipeline
            .fetch(get(&format!("https://enforced.example/page/{number}")))
            .await
            .unwrap();
        assert_eq!(report.outcome, Outcome::Ok);
        assert_eq!(report.robots, Some(allowed(Some(30.0))));
    }
    let (files, pages) = asked(&world);
    assert_eq!(files.len(), 1);
    assert_eq!(pages.len(), 7);
    assert!(pages.iter().all(|(_, persona)| *persona != scout));

    // Another origin of the site has a file of its own, and the same
    // scout asks for it: one address is marked, and no other.
    let other = world
        .pipeline
        .fetch(get("https://www.enforced.example/a"))
        .await
        .unwrap();
    assert_eq!(other.outcome, Outcome::Ok);
    let (files, pages) = asked(&world);
    assert_eq!(
        files,
        [
            ("https://enforced.example/robots.txt".to_owned(), scout),
            ("https://www.enforced.example/robots.txt".to_owned(), scout),
        ]
    );
    assert!(pages.iter().all(|(_, persona)| *persona != scout));

    // A day and a half later the file is due: the same scout asks again,
    // before the page.
    tokio::time::sleep(Duration::from_hours(36)).await;
    world
        .pipeline
        .fetch(get("https://enforced.example/later"))
        .await
        .unwrap();
    let (files, _) = asked(&world);
    assert_eq!(files.len(), 3);
    assert_eq!(
        files[2],
        ("https://enforced.example/robots.txt".to_owned(), scout)
    );
    assert_eq!(
        world.script.urls().last().map(String::as_str),
        Some("https://enforced.example/later")
    );
    world.shut_down().await;
}

/// The scout's ruling is kept for the whole request (QA round three):
/// what the pipeline holds in memory of a site's scout is looked at again
/// after half a minute, and a scout chosen inside the request was then
/// forgotten by it when its file took longer than that. The scout, its
/// visit open, read the page.
#[tokio::test(start_paused = true)]
async fn a_scout_whose_file_took_long_still_reads_none_of_the_sites_pages() {
    let mut world = World::new(2, SITES);
    robots_txt(&world, |url| file(url, 200, RULES));
    world.script.takes(Duration::from_secs(31));

    let first = world
        .pipeline
        .fetch(get("https://enforced.example/a"))
        .await
        .unwrap();
    assert_eq!(first.outcome, Outcome::Ok);

    let (files, pages) = asked(&world);
    assert_eq!(files.len(), 1, "{files:?}");
    let scout = files[0].1;
    assert_eq!(world.backend.scout_of("enforced.example"), Some(scout));
    assert_eq!(pages.len(), 1, "{pages:?}");
    assert_ne!(pages[0].1, scout, "the scout read the page");
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_crawl_delay_is_kept_to_where_the_file_is_enforced_and_only_there() {
    // A scout and one reader.
    let mut world = World::new(2, SITES);
    robots_txt(&world, |url| file(url, 200, RULES));

    let starts = |world: &World, host: &str| -> Vec<chrono::DateTime<chrono::Utc>> {
        world
            .script
            .seen()
            .iter()
            .filter(|seen| {
                seen.job.url.host_str() == Some(host) && seen.job.url.path() != "/robots.txt"
            })
            .map(|seen| seen.at)
            .collect()
    };

    for number in 0..5 {
        let report = world
            .pipeline
            .fetch(get(&format!("https://enforced.example/{number}")))
            .await
            .unwrap();
        assert_eq!(report.outcome, Outcome::Ok);
    }
    let enforced = starts(&world, "enforced.example");
    assert_eq!(enforced.len(), 5);
    for pair in enforced.windows(2) {
        let gap = pair[1] - pair[0];
        // What the site asked for, and up to a fifth more: never less,
        // and never the same twice.
        assert!(
            gap >= Span::seconds(30) && gap <= Span::seconds(37),
            "{gap}"
        );
    }
    let mut gaps: Vec<_> = enforced.windows(2).map(|pair| pair[1] - pair[0]).collect();
    gaps.dedup();
    assert_eq!(gaps.len(), 4);

    // The same file where it is only reported: the verdict says what the
    // site asks for, and the pace is the profile's.
    for number in 0..5 {
        world
            .pipeline
            .fetch(get(&format!("https://reported.example/{number}")))
            .await
            .unwrap();
    }
    let reported = starts(&world, "reported.example");
    assert_eq!(reported.len(), 5);
    for pair in reported.windows(2) {
        assert!(
            pair[1] - pair[0] < Span::seconds(10),
            "{}",
            pair[1] - pair[0]
        );
    }
    let last = world.backend.records().last().cloned().unwrap();
    assert_eq!(last.robots.unwrap().crawl_delay, Some(30.0));
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn where_a_file_is_reported_nothing_waits_and_nothing_is_refused() {
    let mut world = World::new(3, SITES);
    robots_txt(&world, |url| file(url, 200, RULES));

    // The first fetch has no verdict and does not wait for one.
    let first = world
        .pipeline
        .fetch(get("https://reported.example/private/a"))
        .await
        .unwrap();
    assert_eq!(first.outcome, Outcome::Ok);
    assert_eq!(first.robots, Some(UNASKED));
    assert_eq!(world.script.urls()[0], "https://reported.example/private/a");

    // The scout follows; the next result of the origin has the verdict,
    // and the page is fetched whatever it says.
    tokio::time::sleep(Duration::from_mins(2)).await;
    let (files, pages) = asked(&world);
    assert_eq!(files.len(), 1);
    let scout = files[0].1;
    assert_ne!(pages[0].1, scout);
    assert_eq!(world.backend.scout_of("reported.example"), Some(scout));

    let second = world
        .pipeline
        .fetch(get("https://reported.example/private/b"))
        .await
        .unwrap();
    assert_eq!(second.outcome, Outcome::Ok);
    assert_eq!(
        second.robots,
        Some(RobotsVerdict {
            fetched: true,
            allowed: false,
            matched_rule: Some("Disallow: /private".to_owned()),
            crawl_delay: Some(30.0),
            url: None,
        })
    );
    assert_eq!(second.attempts.len(), 1);
    let (files, pages) = asked(&world);
    assert_eq!((files.len(), pages.len()), (1, 2));
    assert!(pages.iter().all(|(_, persona)| *persona != scout));

    // Many fetches at once while nothing is known: one scout, one request.
    let mut burst = Vec::new();
    for number in 0..6 {
        let pipeline = world.pipeline.clone();
        burst.push(tokio::spawn(async move {
            pipeline
                .fetch(get(&format!("https://www.reported.example/{number}")))
                .await
                .unwrap()
        }));
    }
    for fetch in burst {
        assert_eq!(fetch.await.unwrap().outcome, Outcome::Ok);
    }
    tokio::time::sleep(Duration::from_mins(2)).await;
    let (files, _) = asked(&world);
    assert_eq!(
        files[1..],
        [("https://www.reported.example/robots.txt".to_owned(), scout)]
    );
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_file_that_is_not_there_allows_everything_and_one_that_cannot_be_had_nothing() {
    let mut world = World::new(4, SITES);
    robots_txt(&world, |url| {
        if url.starts_with("https://enforced.example") {
            file(url, 404, "Not found")
        } else {
            server_error(503)
        }
    });

    // No file: asked once, everything allowed for about a day.
    for path in ["/a", "/private/b"] {
        let report = world
            .pipeline
            .fetch(get(&format!("https://enforced.example{path}")))
            .await
            .unwrap();
        assert_eq!(report.outcome, Outcome::Ok);
        assert_eq!(report.robots, Some(allowed(None)));
    }
    let missing = world
        .backend
        .robots_entry("https://enforced.example")
        .unwrap();
    assert_eq!(
        (missing.status, missing.body, missing.unreachable),
        (Some(404), None, false)
    );
    assert_eq!(asked(&world).0.len(), 1);

    // A server error: nothing is known, so nothing of the origin is
    // fetched (RFC 9309: unreachable means disallowed) until the file is
    // asked for again an hour later. A caller that waits is told so.
    let before = world.script.seen().len();
    let refused = world
        .pipeline
        .fetch(get("https://down.enforced.example/a"))
        .await
        .unwrap();
    assert_eq!(refused.outcome, Outcome::RobotsDenied);
    assert_eq!(refused.reason.as_deref(), Some(ROBOTS_UNAVAILABLE));
    assert_eq!(refused.robots, Some(UNREACHABLE));
    assert_eq!(refused.attempts.len(), 0);
    let down = world
        .backend
        .robots_entry("https://down.enforced.example")
        .unwrap();
    assert_eq!(
        (down.status, down.body.clone(), down.unreachable),
        (Some(503), None, true)
    );
    assert_eq!(down.expires_at - down.fetched_at, Span::hours(1));
    assert_eq!(refused.retry_at, Some(down.expires_at));
    assert_eq!(world.script.seen().len(), before + 1);

    // Inside the hour nobody asks again, and a job's page waits for it.
    tokio::time::sleep(Duration::from_mins(20)).await;
    let again = world
        .pipeline
        .fetch(get("https://down.enforced.example/b"))
        .await
        .unwrap();
    assert_eq!(again.reason.as_deref(), Some(ROBOTS_UNAVAILABLE));
    assert_eq!(again.robots, Some(UNREACHABLE));
    let (_keep, stop) = never();
    let waiting = world
        .pipeline
        .fetch_for_job(
            RequestId::new(),
            get("https://down.enforced.example/c"),
            None,
            stop.clone(),
        )
        .await
        .unwrap();
    let JobFetch::Deferred(deferred) = waiting else {
        panic!("the page did not wait: {waiting:?}");
    };
    assert_eq!(deferred.reason, Refusal::RobotsUnavailable);
    assert_eq!(deferred.retry_at, Some(down.expires_at));
    assert_eq!(world.script.seen().len(), before + 1);

    // After it the same scout asks once more.
    tokio::time::sleep(Duration::from_mins(41)).await;
    let later = world
        .pipeline
        .fetch(get("https://down.enforced.example/d"))
        .await
        .unwrap();
    assert_eq!(later.outcome, Outcome::RobotsDenied);
    assert_eq!(later.robots, Some(UNREACHABLE));
    let (files, _) = asked(&world);
    assert_eq!(files.len(), 3);
    assert_eq!(files[1].1, files[2].1);
    assert_eq!(files[2].0, "https://down.enforced.example/robots.txt");

    // Where the file is reported the page is fetched all the same, and
    // once the scout found the file unreachable the result says so.
    let first = world
        .pipeline
        .fetch(get("https://down.reported.example/a"))
        .await
        .unwrap();
    assert_eq!(first.outcome, Outcome::Ok);
    assert_eq!(first.robots, Some(UNASKED));
    tokio::time::sleep(Duration::from_mins(2)).await;
    let second = world
        .pipeline
        .fetch(get("https://down.reported.example/b"))
        .await
        .unwrap();
    assert_eq!(second.outcome, Outcome::Ok);
    assert_eq!(second.robots, Some(UNREACHABLE));
    world.shut_down().await;
}

/// QA round four's pool0-01: level0-04 reached only a file kept as
/// unreachable. A file the scout could not bring because its attempt
/// failed before the site had a say (the proxy refused the `CONNECT`, or
/// could not reach the site) is not kept, and the page it refuses says
/// `allowed: false` all the same, at level 0 and in a browser.
#[tokio::test(start_paused = true)]
async fn a_file_no_scout_could_bring_is_never_allowed_beside_its_refusal() {
    let mut world = World::new(4, SITES);
    let refused = || {
        AttemptOutput::failed(
            Outcome::ProviderError,
            "proxy_refused",
            Courtesy::NotTheSite,
        )
    };
    world
        .script
        .when_plain(move |job| (job.url.path() == "/robots.txt").then(refused));
    robots_txt(&world, move |_| refused());
    let plain = FetchOrder {
        level: Level::Plain,
        ..get("https://enforced.example/a")
    };
    for order in [plain, get("https://enforced.example/b")] {
        let level = order.level;
        let report = world.pipeline.fetch(order).await.unwrap();
        assert_eq!(report.outcome, Outcome::RobotsDenied, "{level:?}");
        assert_eq!(
            report.reason.as_deref(),
            Some(ROBOTS_UNAVAILABLE),
            "{level:?}"
        );
        assert_eq!(report.robots, Some(UNREACHABLE), "{level:?}");
        assert_eq!(report.attempts.len(), 0, "{level:?}");
    }
    assert!(
        world
            .backend
            .robots_entry("https://enforced.example")
            .is_none()
    );
    // No page of the origin was asked for.
    assert_eq!(asked(&world).1, []);
    assert!(
        world
            .script
            .plain_seen()
            .iter()
            .all(|seen| seen.job.url.path() == "/robots.txt")
    );
    world.shut_down().await;
}

/// QA round four's pool0-04: a session pinned to the site's scout read
/// the site as a person, from the address its level 0 leaves by. The
/// pipeline keeps the scout out of a pinned request too: nobody may
/// serve it, and nothing of the site is asked. (The API refuses such a
/// request before it begins: `409 session_persona_conflict`,
/// `robots.scout`.)
#[tokio::test(start_paused = true)]
async fn a_request_pinned_to_the_sites_scout_reads_nothing_of_it() {
    let mut world = World::new(4, SITES);
    robots_txt(&world, |url| file(url, 200, RULES));
    let first = world
        .pipeline
        .fetch(get("https://enforced.example/a"))
        .await
        .unwrap();
    assert_eq!(first.outcome, Outcome::Ok);
    let scout = world.backend.scout_of("enforced.example").unwrap();
    let address = Url::parse("https://www.enforced.example/x").unwrap();
    assert_eq!(
        world.pipeline.scout_at(&address).await.unwrap(),
        Some(scout)
    );
    let elsewhere = Url::parse("https://reported.example/x").unwrap();
    assert_eq!(world.pipeline.scout_at(&elsewhere).await.unwrap(), None);

    // Long after the desk forgot whom it asked (`RECHECK`): the store
    // remembers, and the course learns it.
    tokio::time::sleep(Duration::from_secs(31)).await;
    let before = world.script.seen().len();
    let pinned = world
        .pipeline
        .fetch(FetchOrder {
            pin: Some(scout),
            ..get("https://enforced.example/b")
        })
        .await
        .unwrap();
    assert_ne!(pinned.outcome, Outcome::Ok);
    assert_eq!(pinned.reason.as_deref(), Some(SESSION_PERSONA_CONFLICT));
    assert_eq!(pinned.attempts, []);
    assert_eq!(world.script.seen().len(), before);
    // A flow whose later site's scout it is: nothing of the flow either.
    tokio::time::sleep(Duration::from_secs(31)).await;
    let flow = world
        .pipeline
        .fetch(FetchOrder {
            pin: Some(scout),
            ..flow_through(&[
                "https://free.example/start",
                "https://enforced.example/later",
            ])
        })
        .await
        .unwrap();
    assert_eq!(flow.reason.as_deref(), Some(SESSION_PERSONA_CONFLICT));
    assert_eq!(flow.attempts, []);
    assert_eq!(world.script.seen().len(), before);

    // Another persona pinned reads it as before.
    let reader = (0..4).map(id).find(|persona| *persona != scout).unwrap();
    let read = world
        .pipeline
        .fetch(FetchOrder {
            pin: Some(reader),
            ..get("https://enforced.example/c")
        })
        .await
        .unwrap();
    assert_eq!(read.outcome, Outcome::Ok, "{:?}", read.reason);
    assert_eq!(read.attempts[0].persona_id, Some(reader));
    world.shut_down().await;
}

/// QA round four's pool0-02: a robots.txt whose attempt failed before the
/// site had a say was asked for again at every fetch of the origin, and
/// each refusal named a later moment. Nothing is kept of it, and it is
/// asked for again a minute later (spec §14): the fetches meanwhile are
/// refused with the same `retry_at`, and nobody asks.
#[tokio::test(start_paused = true)]
async fn a_file_nobody_could_ask_for_is_asked_for_again_a_minute_later() {
    let mut world = World::new(4, SITES);
    robots_txt(&world, |_| {
        AttemptOutput::failed(
            Outcome::ProviderError,
            "proxy_refused",
            Courtesy::NotTheSite,
        )
    });
    let mut moments = Vec::new();
    for path in ["/a", "/b", "/c", "/d"] {
        let report = world
            .pipeline
            .fetch(get(&format!("https://enforced.example{path}")))
            .await
            .unwrap();
        assert_eq!(report.outcome, Outcome::RobotsDenied, "{path}");
        assert_eq!(report.reason.as_deref(), Some(ROBOTS_UNAVAILABLE), "{path}");
        assert_eq!(report.robots, Some(UNREACHABLE), "{path}");
        moments.push(report.retry_at.unwrap());
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    assert_eq!(asked(&world).0.len(), 1, "the file was asked for once");
    assert!(moments.iter().all(|at| *at == moments[0]), "{moments:?}");
    // A job's page waits for the same moment.
    let (_keep, stop) = never();
    let waiting = world
        .pipeline
        .fetch_for_job(
            RequestId::new(),
            get("https://enforced.example/job"),
            None,
            stop,
        )
        .await
        .unwrap();
    let JobFetch::Deferred(deferred) = waiting else {
        panic!("the page did not wait: {waiting:?}");
    };
    assert_eq!(deferred.reason, Refusal::RobotsUnavailable);
    assert_eq!(deferred.retry_at, Some(moments[0]));
    assert_eq!(asked(&world).0.len(), 1);
    assert!(
        world
            .backend
            .robots_entry("https://enforced.example")
            .is_none()
    );

    // A minute after the first try it is asked for again.
    tokio::time::sleep(Duration::from_secs(45)).await;
    let again = world
        .pipeline
        .fetch(get("https://enforced.example/e"))
        .await
        .unwrap();
    assert_eq!(again.reason.as_deref(), Some(ROBOTS_UNAVAILABLE));
    assert_eq!(asked(&world).0.len(), 2);
    assert!(again.retry_at.unwrap() > moments[0]);
    world.shut_down().await;
}

/// The note of a road nobody could ask on is that road's (review of
/// #99): the plain client of level 0 failed, and the scout's browser asks
/// for the file at once and brings it, for every level.
#[tokio::test(start_paused = true)]
async fn one_road_that_could_not_ask_keeps_the_other_from_nothing() {
    let mut world = World::new(4, SITES);
    world.script.when_plain(|job| {
        (job.url.path() == "/robots.txt").then(|| {
            AttemptOutput::failed(
                Outcome::ProviderError,
                "proxy_refused",
                Courtesy::NotTheSite,
            )
        })
    });
    robots_txt(&world, |url| file(url, 200, RULES));
    let plain = world
        .pipeline
        .fetch(FetchOrder {
            level: Level::Plain,
            ..get("https://enforced.example/a")
        })
        .await
        .unwrap();
    assert_eq!(plain.reason.as_deref(), Some(ROBOTS_UNAVAILABLE));
    let browser = world
        .pipeline
        .fetch(get("https://enforced.example/b"))
        .await
        .unwrap();
    assert_eq!(browser.outcome, Outcome::Ok, "{:?}", browser.reason);
    assert_eq!(browser.robots, Some(allowed(Some(30.0))));
    assert_eq!(asked(&world).0.len(), 1);
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_scout_that_is_turned_away_cools_down_like_any_persona() {
    let mut world = World::new(4, SITES);
    robots_txt(&world, |_| blocked(Outcome::Forbidden, 1.0));

    let report = world
        .pipeline
        .fetch(get("https://enforced.example/a"))
        .await
        .unwrap();
    assert_eq!(report.outcome, Outcome::RobotsDenied);
    assert_eq!(report.reason.as_deref(), Some(ROBOTS_UNAVAILABLE));
    let (files, pages) = asked(&world);
    // Asked once: a file that did not come is not asked for from another
    // address.
    assert_eq!((files.len(), pages.len()), (1, 0));
    let scout = files[0].1;
    let entry = world
        .backend
        .robots_entry("https://enforced.example")
        .unwrap();
    assert!(entry.unreachable);
    assert_eq!(entry.status, Some(403));
    // The site refused one of our addresses: it cools down for the site,
    // and the block counts on the site's breaker.
    let state = world
        .backend
        .domain_state(scout, "enforced.example")
        .unwrap();
    assert!(
        state
            .cooldown_until
            .is_some_and(|until| until > world.now())
    );
    assert_eq!(state.last_outcome, Some(Outcome::Forbidden));
    assert!(world.backend.breaker("enforced.example").is_some());
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_request_may_ask_for_more_care_than_the_policy_and_never_for_less() {
    let mut world = World::new(4, SITES);
    robots_txt(&world, |url| file(url, 200, RULES));
    let wishing = |url: &str, robots| FetchOrder { robots, ..get(url) };

    // The policy leaves the file alone: a request cannot have it enforced,
    // and is told so in place of a page that would not have been checked.
    let ignored = world
        .pipeline
        .fetch(wishing("https://quiet.example/a", RobotsWish::Enforce))
        .await
        .unwrap();
    assert_eq!(ignored.outcome, Outcome::RobotsDenied);
    assert_eq!(ignored.reason.as_deref(), Some("robots_ignored"));
    assert_eq!(ignored.robots, Some(UNASKED));
    // Asking for a report there asks nobody: nothing will ever be known.
    let nothing = world
        .pipeline
        .fetch(wishing("https://quiet.example/a", RobotsWish::Report))
        .await
        .unwrap();
    assert_eq!(nothing.outcome, Outcome::Ok);
    assert_eq!(nothing.robots, Some(UNASKED));
    assert_eq!(asked(&world).0, []);

    // The policy enforces: a request cannot ask for less.
    for wish in [RobotsWish::Report, RobotsWish::Ignore] {
        let refused = world
            .pipeline
            .fetch(wishing("https://enforced.example/private/a", wish))
            .await
            .unwrap();
        assert_eq!(refused.outcome, Outcome::RobotsDenied);
        assert_eq!(refused.reason.as_deref(), Some("robots_enforced"));
        assert_eq!(refused.attempts.len(), 0);
    }
    assert_eq!(world.script.seen().len(), 1);

    // The policy reports: a request may have the file enforced, and then
    // waits for the verdict like any enforced fetch.
    let enforced = world
        .pipeline
        .fetch(wishing(
            "https://reported.example/private/a",
            RobotsWish::Enforce,
        ))
        .await
        .unwrap();
    assert_eq!(enforced.outcome, Outcome::RobotsDenied);
    assert_eq!(enforced.reason, None);
    assert_eq!(
        enforced.robots.unwrap().matched_rule.as_deref(),
        Some("Disallow: /private")
    );
    assert_eq!(
        world.script.urls(),
        [
            "https://quiet.example/a",
            "https://reported.example/robots.txt"
        ]
    );
    // And one that wants no verdict gets none, with the file known or not.
    let unasked = world
        .pipeline
        .fetch(wishing(
            "https://reported.example/private/a",
            RobotsWish::Ignore,
        ))
        .await
        .unwrap();
    assert_eq!(unasked.outcome, Outcome::Ok);
    assert_eq!(unasked.robots, Some(UNASKED));
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn nobody_scouts_a_site_that_every_persona_reads() {
    // One persona: it reads, so it cannot ask.
    let mut alone = World::new(1, SITES);
    robots_txt(&alone, |url| file(url, 200, RULES));
    let report = alone
        .pipeline
        .fetch(get("https://enforced.example/a"))
        .await
        .unwrap();
    assert_eq!(report.outcome, Outcome::RobotsDenied);
    assert_eq!(report.reason.as_deref(), Some(ROBOTS_NO_SCOUT));
    // Nothing could be had of the file, and the page it refuses never
    // says `allowed` (QA round four's pool0-01).
    assert_eq!(report.robots, Some(UNREACHABLE));
    assert!(report.retry_at.is_some());
    assert_eq!(alone.script.seen().len(), 0);
    assert_eq!(alone.backend.scout_of("enforced.example"), None);
    // Where the file is only reported, the page is fetched without it.
    let reported = alone
        .pipeline
        .fetch(get("https://reported.example/a"))
        .await
        .unwrap();
    assert_eq!(reported.outcome, Outcome::Ok);
    assert_eq!(reported.robots, Some(UNASKED));
    tokio::time::sleep(Duration::from_mins(5)).await;
    assert_eq!(alone.script.urls(), ["https://reported.example/a"]);
    alone.shut_down().await;

    // Three personas that have all read a page of the site.
    let mut world = World::new(3, SITES);
    robots_txt(&world, |url| file(url, 200, RULES));
    for number in 0..3 {
        world
            .backend
            .with_domain_state(id(number), "shop.enforced.example", |state| {
                state.last_request_at = Some(common::noon());
            });
    }
    let (_keep, stop) = never();
    let waiting = world
        .pipeline
        .fetch_for_job(
            RequestId::new(),
            get("https://enforced.example/a"),
            None,
            stop,
        )
        .await
        .unwrap();
    let JobFetch::Deferred(deferred) = waiting else {
        panic!("the page did not wait: {waiting:?}");
    };
    assert_eq!(deferred.reason, Refusal::RobotsUnavailable);
    assert_eq!(deferred.retry_at, Some(world.now() + Span::hours(1)));
    assert_eq!(world.script.seen().len(), 0);

    // A fourth persona that never read it can ask.
    world
        .backend
        .put_persona(common::persona(3, true), true, common::network(3));
    tokio::time::sleep(Duration::from_secs(10)).await;
    let report = world
        .pipeline
        .fetch(get("https://enforced.example/a"))
        .await
        .unwrap();
    assert_eq!(report.outcome, Outcome::Ok);
    let (files, pages) = asked(&world);
    assert_eq!(
        files,
        [("https://enforced.example/robots.txt".to_owned(), id(3))]
    );
    assert_ne!(pages[0].1, id(3));
    world.shut_down().await;
}

/// QA round four's F248: a session opened for a host of a site reads it
/// as a person, so its persona never becomes the site's scout while the
/// session is open, neither when a fetch needs one nor on the operator's
/// word. A session that ended, or one for another site, keeps nobody out.
#[tokio::test(start_paused = true)]
async fn a_persona_whose_session_is_open_for_a_site_never_scouts_it() {
    // Whichever of the two holds the session, the other one asks.
    for holder in 0..2 {
        let other = 1 - holder;
        let mut world = World::new(2, SITES);
        robots_txt(&world, |url| file(url, 200, RULES));
        let ends = world.now() + Span::minutes(10);
        world
            .backend
            .put_session("www.enforced.example", id(holder), ends);
        let report = world
            .pipeline
            .fetch(get("https://enforced.example/a"))
            .await
            .unwrap();
        assert_eq!(report.outcome, Outcome::Ok);
        assert_eq!(
            world.backend.scout_of("enforced.example"),
            Some(id(other)),
            "the session of {holder}"
        );
        world.shut_down().await;

        // The operator's word, before anybody read the site.
        let mut world = World::new(2, SITES);
        let ends = world.now() + Span::minutes(10);
        world
            .backend
            .put_session("shop.enforced.example", id(holder), ends);
        let new = world
            .pipeline
            .replace_scout("enforced.example")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(new.scout, id(other), "the session of {holder}");
        // Nobody else may ask: the scout it had and the session's persona
        // are all there is.
        assert_eq!(
            world
                .pipeline
                .replace_scout("enforced.example")
                .await
                .unwrap(),
            None
        );
        assert_eq!(world.backend.scout_of("enforced.example"), Some(id(other)));
        world.shut_down().await;
    }

    // A session that ended, or one for another site, changes nothing: the
    // scout is the one drawn without them, whoever holds them.
    let mut drawn = Vec::new();
    for holder in 0..2 {
        let mut world = World::new(2, SITES);
        robots_txt(&world, |url| file(url, 200, RULES));
        let now = world.now();
        world
            .backend
            .put_session("enforced.example", id(holder), now - Span::seconds(1));
        world
            .backend
            .put_session("notenforced.example", id(holder), now + Span::minutes(10));
        world
            .backend
            .put_session("other.example", id(holder), now + Span::minutes(10));
        let report = world
            .pipeline
            .fetch(get("https://enforced.example/a"))
            .await
            .unwrap();
        assert_eq!(report.outcome, Outcome::Ok);
        drawn.push(world.backend.scout_of("enforced.example").unwrap());
        world.shut_down().await;
    }
    assert_eq!(drawn[0], drawn[1]);
}

/// F264: sessions opened for a site on every persona that could ask for
/// its file left a site that enforces it without a scout, and every key's
/// fetches of it were refused. When nobody else may ask, the persona of a
/// session does, whichever of the site's hosts the session is for.
#[tokio::test(start_paused = true)]
async fn sessions_never_leave_a_site_that_enforces_its_file_without_a_scout() {
    let hold_all = |world: &World, host: &str, personas: std::ops::Range<u8>| {
        for number in personas {
            world
                .backend
                .put_session(host, id(number), world.now() + Span::minutes(10));
        }
    };
    let read = async |world: &World| {
        world
            .pipeline
            .fetch(get("https://enforced.example/a"))
            .await
            .unwrap()
    };
    for host in ["enforced.example", "free.enforced.example"] {
        let mut world = World::new(3, HOSTS);
        robots_txt(&world, |url| file(url, 200, RULES));
        hold_all(&world, host, 0..3);
        assert_eq!(read(&world).await.outcome, Outcome::Ok, "{host}");
        let scout = world.backend.scout_of("enforced.example").unwrap();
        let (files, pages) = asked(&world);
        assert_eq!(
            files,
            [("https://enforced.example/robots.txt".to_owned(), scout)]
        );
        assert_ne!(pages[0].1, scout);
        world.shut_down().await;
    }

    // One of them free of sessions is taken before any that has one.
    let mut world = World::new(3, HOSTS);
    robots_txt(&world, |url| file(url, 200, RULES));
    hold_all(&world, "enforced.example", 0..2);
    assert_eq!(read(&world).await.outcome, Outcome::Ok);
    assert_eq!(world.backend.scout_of("enforced.example"), Some(id(2)));
    world.shut_down().await;

    // The scout is retired while every other persona has a session.
    let mut world = World::new(3, HOSTS);
    robots_txt(&world, |url| file(url, 200, RULES));
    hold_all(&world, "enforced.example", 0..2);
    let first = world
        .pipeline
        .replace_scout("enforced.example")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first.scout, id(2));
    // A scout that asks is no reason to take a session's persona.
    assert_eq!(
        world
            .pipeline
            .replace_scout("enforced.example")
            .await
            .unwrap(),
        None
    );
    world.backend.remove_persona(id(2));
    assert_eq!(read(&world).await.outcome, Outcome::Ok);
    let next = world.backend.scout_of("enforced.example").unwrap();
    assert!([id(0), id(1)].contains(&next), "{next}");
    world.shut_down().await;

    // The scout is quarantined: the site keeps it, as it would without
    // sessions, and the operator may give it another one.
    let mut world = World::new(3, HOSTS);
    robots_txt(&world, |url| file(url, 200, RULES));
    hold_all(&world, "enforced.example", 0..2);
    world
        .pipeline
        .replace_scout("enforced.example")
        .await
        .unwrap();
    world
        .backend
        .put_persona(common::persona(2, true), false, common::network(2));
    let replaced = world
        .pipeline
        .replace_scout("enforced.example")
        .await
        .unwrap()
        .expect("nobody took the scout's place");
    assert_eq!(replaced.previous, Some(id(2)));
    assert!([id(0), id(1)].contains(&replaced.scout));
    assert_eq!(read(&world).await.outcome, Outcome::Ok);
    world.shut_down().await;

    // A persona whose session is reading a page of the site right now has
    // read it: another session's persona asks, whoever the reader is.
    for reader in 0..3 {
        let mut world = World::new(3, HOSTS);
        robots_txt(&world, |url| file(url, 200, RULES));
        hold_all(&world, "free.enforced.example", 0..3);
        world.script.takes(Duration::from_mins(1));
        let pipeline = world.pipeline.clone();
        let reading = tokio::spawn(async move {
            pipeline
                .fetch(FetchOrder {
                    pin: Some(id(reader)),
                    ..get("https://free.enforced.example/a")
                })
                .await
                .unwrap()
        });
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert!(!reading.is_finished());
        assert_eq!(read(&world).await.outcome, Outcome::Ok);
        assert_eq!(reading.await.unwrap().outcome, Outcome::Ok);
        assert_ne!(world.backend.scout_of("enforced.example"), Some(id(reader)));
        world.shut_down().await;
    }

    // Whoever read the site may not ask, with a session or without.
    let mut world = World::new(3, HOSTS);
    hold_all(&world, "enforced.example", 0..3);
    for number in 0..3 {
        world
            .backend
            .with_domain_state(id(number), "enforced.example", |state| {
                state.last_request_at = Some(common::noon());
            });
    }
    assert_eq!(read(&world).await.reason.as_deref(), Some(ROBOTS_NO_SCOUT));
    world.shut_down().await;

    // A pool of one has nobody to ask, with a session or without.
    let mut world = World::new(1, HOSTS);
    hold_all(&world, "enforced.example", 0..1);
    assert_eq!(read(&world).await.reason.as_deref(), Some(ROBOTS_NO_SCOUT));
    world.shut_down().await;

    // Where the file closes nothing, no session loses its persona for it.
    let mut world = World::new(3, HOSTS);
    for host in ["reported.example", "quiet.example"] {
        hold_all(&world, host, 0..3);
        let url = Url::parse(&format!("https://{host}/sitemap.xml")).unwrap();
        assert_eq!(
            world
                .pipeline
                .scout_for(&url, &[], 1, Level::Human)
                .await
                .unwrap(),
            None
        );
        let page = format!("https://{host}/a");
        assert_eq!(
            world.pipeline.fetch(get(&page)).await.unwrap().outcome,
            Outcome::Ok
        );
        assert_eq!(world.backend.scout_of(host), None);
    }
    world.shut_down().await;
}

/// Review of #122: level 0 leaves by the scout's proxy where the pool has
/// no plain exit of its own, so a site whose every persona is in a session
/// was closed to it for every key, whatever its policy. One of the
/// sessions' personas is its scout then, and its address serves the site
/// from there on.
#[tokio::test(start_paused = true)]
async fn sessions_never_leave_a_sites_level_0_without_an_address() {
    for host in ["quiet.example", "reported.example", "enforced.example"] {
        let mut world = World::new(3, SITES);
        world.script.when_plain(|job| {
            (job.url.path() == "/robots.txt").then(|| file(job.url.as_str(), 200, RULES))
        });
        for number in 0..3 {
            world
                .backend
                .put_session(host, id(number), world.now() + Span::minutes(10));
        }
        for path in ["a", "b", "c"] {
            let plain = FetchOrder {
                level: Level::Plain,
                ..get(&format!("https://{host}/{path}"))
            };
            let report = world.pipeline.fetch(plain).await.unwrap();
            assert_eq!(report.outcome, Outcome::Ok, "{host}: {:?}", report.reason);
        }
        let scout = world.backend.scout_of(host).unwrap();
        let exit = (0..3)
            .map(|number| common::persona(number, true))
            .find(|persona| persona.id == scout)
            .unwrap()
            .proxy_id;
        let seen = world.script.plain_seen();
        assert!(seen.len() >= 3);
        for seen in seen {
            assert_eq!(seen.job.route, PlainRoute::Pool(exit), "{host}");
        }
        world.shut_down().await;
    }
}

/// F283: a request of level 0 that waits for the site's one place leaves by
/// the address the site has when its turn comes, not by that of the scout
/// it had before.
#[tokio::test(start_paused = true)]
async fn level_0_that_waited_leaves_by_the_address_of_the_scout_there_is_now() {
    let mut world = World::new(
        3,
        "defaults: { pacing: patient, active_hours: ignore }\ndomains: {}\n",
    );
    world.script.takes(Duration::from_secs(20));
    let ask = |path: &str| {
        let pipeline = world.pipeline.clone();
        let order = FetchOrder {
            level: Level::Plain,
            ..get(&format!("https://quiet.example/{path}"))
        };
        tokio::spawn(async move { pipeline.fetch(order).await.unwrap() })
    };
    let first = ask("a");
    tokio::time::sleep(Duration::from_secs(1)).await;
    let waiting = ask("b");
    tokio::time::sleep(Duration::from_secs(1)).await;
    // The first is under way, the second waits for it.
    assert_eq!(world.script.plain_seen().len(), 1);
    let new = world.pipeline.replace_scout("quiet.example").await;
    let new = new.unwrap().unwrap();
    let before = new.previous.unwrap();

    assert_eq!(first.await.unwrap().outcome, Outcome::Ok);
    assert_eq!(waiting.await.unwrap().outcome, Outcome::Ok);
    let exit_of = |scout: PersonaId| {
        (0..3)
            .map(|number| common::persona(number, true))
            .find(|persona| persona.id == scout)
            .unwrap()
            .proxy_id
    };
    let routes: Vec<PlainRoute> = world
        .script
        .plain_seen()
        .iter()
        .map(|seen| seen.job.route)
        .collect();
    assert_eq!(
        routes,
        [before, new.scout].map(|scout| PlainRoute::Pool(exit_of(scout)))
    );
    world.shut_down().await;
}

/// Review of #122: the key with the most sessions for a site gives its
/// scout where it has a persona to itself.
#[tokio::test(start_paused = true)]
async fn the_key_with_the_most_sessions_for_a_site_gives_its_scout() {
    let scout_of = async |sessions: &[(ApiKeyId, u8)]| {
        let mut world = World::new(3, SITES);
        robots_txt(&world, |url| file(url, 200, RULES));
        for (key, number) in sessions {
            let ends = world.now() + Span::minutes(10);
            world
                .backend
                .put_session_of(*key, "www.enforced.example", id(*number), ends);
        }
        let report = world
            .pipeline
            .fetch(get("https://enforced.example/a"))
            .await
            .unwrap();
        assert_eq!(report.outcome, Outcome::Ok);
        let scout = world.backend.scout_of("enforced.example").unwrap();
        world.shut_down().await;
        scout
    };
    let (many, few) = (ApiKeyId::new(), ApiKeyId::new());
    for theirs in 0..3 {
        let [one, other] = [(theirs + 1) % 3, (theirs + 2) % 3];
        // One key holds two personas, the other key the third.
        let apart = [(many, one), (many, other), (few, theirs)];
        assert_ne!(scout_of(&apart).await, id(theirs), "{theirs}");
        // The key with the most holds them all, one with the other key.
        let shared = [(many, one), (many, other), (many, theirs), (few, theirs)];
        assert_ne!(scout_of(&shared).await, id(theirs), "{theirs}");
        // The many are sessions, not personas.
        let one_persona = [
            (few, one),
            (few, other),
            (many, theirs),
            (many, theirs),
            (many, theirs),
        ];
        assert_eq!(scout_of(&one_persona).await, id(theirs), "{theirs}");
    }
}

/// The second review of #122: the key with the most sessions for a site
/// does not move the draw by where it puts them. Opening many sessions on
/// another key's persona does not make it the one that is taken: the draw
/// is as it is without them, for every site. (Keys that are not the
/// heaviest can still raise the odds against one persona by opening
/// sessions on all the others; the third review of #122 left that rule.)
#[tokio::test(start_paused = true)]
async fn the_heaviest_key_does_not_move_the_draw_by_where_it_puts_its_sessions() {
    // A session of another key on each persona for each of the sites, and
    // five of one key more on one of the personas.
    let drawn_with = async |target: Option<u8>| {
        let mut world = World::new(3, SITES);
        let ends = world.now() + Span::minutes(10);
        let attacker = ApiKeyId::new();
        let mut drawn = Vec::new();
        for number in 0..40 {
            let site = format!("s{number}.example");
            let hold = |key, persona| world.backend.put_session_of(key, &site, persona, ends);
            (0..3).for_each(|persona| hold(ApiKeyId::new(), id(persona)));
            if let Some(target) = target {
                (0..5).for_each(|_| hold(attacker, id(target)));
            }
            let url = Url::parse(&format!("https://{site}/")).unwrap();
            let scout = world.pipeline.scout_for(&url, &[], 1, Level::Plain).await;
            drawn.push(scout.unwrap().unwrap());
        }
        world.shut_down().await;
        drawn
    };
    let without = drawn_with(None).await;
    for target in 0..3 {
        assert!(without.contains(&id(target)));
        assert_eq!(drawn_with(Some(target)).await, without, "{target}");
    }
}

/// The second review of #122: where level 0 leaves by a plain exit of the
/// pool's own nobody needs a scout, and a crawl that asks for one for a
/// sitemap chooses none.
#[tokio::test(start_paused = true)]
async fn a_plain_exit_of_the_pools_own_needs_no_scout() {
    let mut world = World::new(3, SITES);
    let pipeline = &world.pipeline;
    for site in ["quiet.example", "enforced.example"] {
        assert!(pipeline.needs_scout(site, Level::Plain).await.unwrap());
    }
    world.backend.put_plain_exit(ProxyId::new(), true);
    for site in ["quiet.example", "enforced.example"] {
        let url = Url::parse(&format!("https://{site}/map.xml")).unwrap();
        let scout = pipeline.scout_for(&url, &[], 1, Level::Plain).await;
        assert_eq!(scout.unwrap(), None);
        assert_eq!(world.backend.scout_of(site), None);
        assert!(!pipeline.needs_scout(site, Level::Plain).await.unwrap());
        // A browser asks for it as a persona, and that is the scout.
        assert!(pipeline.needs_scout(site, Level::Human).await.unwrap());
    }
    world.shut_down().await;
}

/// The third review of #122: a level 0 fetch whose file is asked for from a
/// plain exit of the pool's own chooses no scout, though every persona is
/// in a session and the site enforces its file; no session meets the
/// `409` for it.
#[tokio::test(start_paused = true)]
async fn a_level_0_file_from_a_plain_exit_of_the_pools_own_takes_no_session() {
    let mut world = World::new(3, SITES);
    let exit = ProxyId::new();
    world.backend.put_plain_exit(exit, true);
    world.script.when_plain(|job| {
        (job.url.path() == "/robots.txt").then(|| file(job.url.as_str(), 200, RULES))
    });
    for number in 0..3 {
        let ends = world.now() + Span::minutes(10);
        world
            .backend
            .put_session("enforced.example", id(number), ends);
    }
    let plain = FetchOrder {
        level: Level::Plain,
        ..get("https://enforced.example/a")
    };
    let report = world.pipeline.fetch(plain).await.unwrap();

    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    assert_eq!(world.backend.scout_of("enforced.example"), None);
    let seen = world.script.plain_seen();
    let paths: Vec<_> = seen.iter().map(|seen| seen.job.url.path()).collect();
    assert_eq!(paths, ["/robots.txt", "/a"]);
    for seen in &seen {
        assert_eq!(seen.job.route, PlainRoute::Pool(exit));
    }
    world.shut_down().await;
}

/// The third review of #122: under `egress.mode: direct` the plain client
/// leaves from the host, so level 0 needs no scout, and a site whose every
/// persona is in a session is read at level 0 without taking one of them.
#[tokio::test(start_paused = true)]
async fn level_0_from_the_host_takes_no_session_for_a_scout() {
    const DIRECT: &[(&str, &str)] = &[("KAGE__EGRESS__MODE", "direct")];
    let mut world = World::with(3, true, SITES, DIRECT);
    world.script.when_plain(|job| {
        (job.url.path() == "/robots.txt").then(|| file(job.url.as_str(), 200, RULES))
    });
    for site in ["quiet.example", "enforced.example"] {
        for number in 0..3 {
            let ends = world.now() + Span::minutes(10);
            world.backend.put_session(site, id(number), ends);
        }
        assert!(
            !world
                .pipeline
                .needs_scout(site, Level::Plain)
                .await
                .unwrap()
        );
        let url = Url::parse(&format!("https://{site}/map.xml")).unwrap();
        let scout = world.pipeline.scout_for(&url, &[], 1, Level::Plain).await;
        assert_eq!(scout.unwrap(), None, "{site}");
        let plain = FetchOrder {
            level: Level::Plain,
            ..get(&format!("https://{site}/a"))
        };
        let report = world.pipeline.fetch(plain).await.unwrap();
        assert_eq!(report.outcome, Outcome::Ok, "{site}: {:?}", report.reason);
        assert_eq!(world.backend.scout_of(site), None, "{site}");
    }
    let seen = world.script.plain_seen();
    assert!(seen.iter().any(|seen| seen.job.url.path() == "/robots.txt"));
    for seen in seen {
        assert_eq!(seen.job.route, PlainRoute::Host);
    }
    world.shut_down().await;
}

/// Review of #122: on the operator's word a site whose scout is not ready
/// gets one from a session whatever its policy says of the file; it was
/// refused where only a host below the site enforces it.
#[tokio::test(start_paused = true)]
async fn the_operator_gets_a_scout_from_a_session_under_any_policy() {
    const BELOW: &str = "defaults: { pacing: fast, active_hours: ignore }\n\
                         domains:\n  www.partly.example: { robots: enforce }\n";
    let mut world = World::new(3, BELOW);
    robots_txt(&world, |url| file(url, 200, RULES));
    for number in 0..2 {
        let ends = world.now() + Span::minutes(10);
        world
            .backend
            .put_session("www.partly.example", id(number), ends);
        world.backend.put_session("quiet.example", id(number), ends);
    }
    let ends = world.now() + Span::minutes(10);
    world.backend.put_session("quiet.example", id(2), ends);
    // A site that has none and is never asked for its file.
    let none = world.pipeline.replace_scout("quiet.example").await.unwrap();
    assert_eq!(none.expect("the operator got no scout").previous, None);
    let first = world
        .pipeline
        .replace_scout("partly.example")
        .await
        .unwrap();
    assert_eq!(first.unwrap().scout, id(2));
    // Ready: no session's persona is taken in its place.
    let again = world
        .pipeline
        .replace_scout("partly.example")
        .await
        .unwrap();
    assert_eq!(again, None);
    world
        .backend
        .put_persona(common::persona(2, true), false, common::network(2));
    let new = world
        .pipeline
        .replace_scout("partly.example")
        .await
        .unwrap()
        .expect("the operator got no scout");
    assert_eq!(new.previous, Some(id(2)));
    let read = world
        .pipeline
        .fetch(get("https://www.partly.example/a"))
        .await
        .unwrap();
    assert_eq!(read.outcome, Outcome::Ok);
    world.shut_down().await;
}

/// Waits until `count` attempts are under way or made.
async fn until_asked(world: &World, count: usize) {
    while world.script.seen().len() < count {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The pages of `enforced.example` and the hosts below it that the site's
/// scout was sent to read.
fn read_by_the_scout(world: &World) -> Vec<Ask> {
    let scout = world.backend.scout_of("enforced.example");
    let (_, pages) = asked(world);
    pages
        .into_iter()
        .filter(|(page, by)| page.contains("enforced.example") && Some(*by) == scout)
        .collect()
}

/// Review of #122: a fetch that waited for its turn was no reader yet, so
/// its persona could become the site's scout and then read its page. The
/// scout is looked at again when the turn comes: a session's request is
/// refused, and nothing of it leaves.
#[tokio::test(start_paused = true)]
async fn a_session_whose_persona_became_the_scout_while_it_waited_reads_nothing() {
    for reader in 0..3 {
        let mut world = World::new(3, HOSTS);
        robots_txt(&world, |url| file(url, 200, RULES));
        // The reader's key has the most sessions: its persona is taken.
        let (many, few) = (ApiKeyId::new(), ApiKeyId::new());
        for number in 0..3 {
            let key = if number == reader { many } else { few };
            for _ in 0..if number == reader { 3 } else { 1 } {
                let ends = world.now() + Span::minutes(10);
                world
                    .backend
                    .put_session_of(key, "free.enforced.example", id(number), ends);
            }
        }
        world.script.takes(Duration::from_secs(40));
        let pinned = |address: &str| {
            let (pipeline, order) = (world.pipeline.clone(), get(address));
            tokio::spawn(async move {
                let order = FetchOrder {
                    pin: Some(id(reader)),
                    ..order
                };
                pipeline.fetch(order).await.unwrap()
            })
        };
        let busy = pinned("https://elsewhere.example/x");
        until_asked(&world, 1).await;
        let waiting = pinned("https://free.enforced.example/a");
        tokio::time::sleep(Duration::from_secs(2)).await;
        let other = world
            .pipeline
            .fetch(get("https://enforced.example/a"))
            .await
            .unwrap();
        assert_eq!(other.outcome, Outcome::Ok);
        assert_eq!(busy.await.unwrap().outcome, Outcome::Ok);
        assert_eq!(world.backend.scout_of("enforced.example"), Some(id(reader)));
        let refused = waiting.await.unwrap();
        assert_eq!(refused.outcome, Outcome::ProviderError);
        assert_eq!(refused.reason.as_deref(), Some(SESSION_PERSONA_CONFLICT));
        assert_eq!(refused.attempts, []);
        assert_eq!(read_by_the_scout(&world), []);
        // The page it did not read is not one of its day.
        let counted =
            world
                .backend
                .with_domain_state(id(reader), "free.enforced.example", |state| {
                    state.requests_today
                });
        assert_eq!(counted, 0);
        // It keeps its place, though the turn it gave back left it among
        // the site's readers.
        let url = Url::parse("https://enforced.example/b").unwrap();
        let kept = world.pipeline.scout_for(&url, &[], 1, Level::Human).await;
        assert_eq!(kept.unwrap(), Some(id(reader)));
        world.shut_down().await;
    }
}

/// Review of #122: the same of a request of no session. Another persona
/// makes it, and no attempt is spent.
#[tokio::test(start_paused = true)]
async fn a_request_whose_persona_became_the_scout_goes_to_another() {
    // The scout the operator's word draws, whoever waits.
    let mut probe = World::new(3, HOSTS);
    let drawn = probe.pipeline.replace_scout("enforced.example").await;
    let scout = drawn.unwrap().unwrap().scout;
    probe.shut_down().await;

    let mut world = World::new(3, HOSTS);
    robots_txt(&world, |url| file(url, 200, RULES));
    world.script.takes(Duration::from_secs(40));
    // Every persona is busy, and the one that will be the scout is free
    // first.
    let mut busy = Vec::new();
    let mut personas: Vec<PersonaId> = (0..3).map(id).collect();
    personas.sort_by_key(|persona| *persona != scout);
    for persona in personas {
        let pipeline = world.pipeline.clone();
        busy.push(tokio::spawn(async move {
            let order = FetchOrder {
                pin: Some(persona),
                ..get(&format!("https://{persona}.example/x"))
            };
            pipeline.fetch(order).await.unwrap()
        }));
        until_asked(&world, busy.len()).await;
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    let pipeline = world.pipeline.clone();
    let waiting = tokio::spawn(async move {
        let order = FetchOrder {
            max_retries: Some(0),
            ..get("https://free.enforced.example/a")
        };
        pipeline.fetch(order).await.unwrap()
    });
    tokio::time::sleep(Duration::from_secs(2)).await;
    let new = world.pipeline.replace_scout("enforced.example").await;
    assert_eq!(new.unwrap().unwrap().scout, scout);

    let report = waiting.await.unwrap();
    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    assert_eq!(report.attempts.len(), 1);
    assert_ne!(report.attempts[0].persona_id, Some(scout));
    assert_eq!(read_by_the_scout(&world), []);
    for other in busy {
        other.await.unwrap();
    }
    world.shut_down().await;
}

/// Review of #122: the look at the scout when a turn comes waits for a
/// choice that is being made, which may have read the site's readers
/// before the turn was counted.
#[tokio::test(start_paused = true)]
async fn a_turn_waits_for_a_choice_of_the_sites_scout_under_way() {
    let mut world = World::new(3, HOSTS);
    let choosing = world.pipeline.choosing_scouts("enforced.example").await;
    let pipeline = world.pipeline.clone();
    let reading = tokio::spawn(async move {
        let order = FetchOrder {
            pin: Some(id(0)),
            ..get("https://free.enforced.example/a")
        };
        pipeline.fetch(order).await.unwrap()
    });
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(asked(&world).1, []);
    // The choice was made without the reader.
    let now = world.now();
    world
        .backend
        .set_scout("enforced.example", id(0), now)
        .await
        .unwrap();
    drop(choosing);
    let refused = reading.await.unwrap();
    assert_eq!(refused.reason.as_deref(), Some(SESSION_PERSONA_CONFLICT));
    assert_eq!(asked(&world).1, []);
    world.shut_down().await;
}

/// A flow over `a.example` and `free.enforced.example`, whose persona
/// becomes the scout of the second site while its turn is looked at.
async fn flow_turned_back(world: &World, pin: Option<PersonaId>) -> (PersonaId, FetchReport) {
    flow_as(world, pin, Priority::Sync).await
}

/// The same with a priority of its own.
async fn flow_as(
    world: &World,
    pin: Option<PersonaId>,
    priority: Priority,
) -> (PersonaId, FetchReport) {
    let choosing = world.pipeline.choosing_scouts("enforced.example").await;
    let goto = |url: &str| FlowAction::Goto {
        human: None,
        timeout_ms: None,
        url: url.to_owned(),
    };
    let order = FetchOrder {
        pin,
        flow: Some(FlowPlan {
            actions: ["https://a.example/1", "https://free.enforced.example/2"]
                .map(goto)
                .to_vec(),
            typos: false,
        }),
        priority,
        ..get("https://a.example/1")
    };
    let pipeline = world.pipeline.clone();
    let reading = tokio::spawn(async move { pipeline.fetch(order).await.unwrap() });
    tokio::time::sleep(Duration::from_secs(5)).await;
    let turned_back = (0..3)
        .map(id)
        .find(|persona| {
            let state = world
                .backend
                .domain_state(*persona, "free.enforced.example");
            state.is_some()
        })
        .expect("no turn was granted");
    let now = world.now();
    world
        .backend
        .set_scout("enforced.example", turned_back, now)
        .await
        .unwrap();
    drop(choosing);
    (turned_back, reading.await.unwrap())
}

/// The second review of #122: the scouts of a flow's later sites are
/// looked at again too when its turn comes.
#[tokio::test(start_paused = true)]
async fn a_flow_is_turned_back_for_the_scout_of_a_later_site() {
    let mut world = World::new(3, HOSTS);
    let (_, refused) = flow_turned_back(&world, Some(id(0))).await;
    assert_eq!(refused.reason.as_deref(), Some(SESSION_PERSONA_CONFLICT));
    assert_eq!(refused.attempts, []);
    assert!(world.script.seen().is_empty());
    world.shut_down().await;

    let mut world = World::new(3, HOSTS);
    let (scout, report) = flow_turned_back(&world, None).await;
    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    assert_eq!(report.attempts.len(), 1);
    assert_ne!(report.attempts[0].persona_id, Some(scout));
    world.shut_down().await;
}

/// The second review of #122: a turn that was a half-open breaker's trial
/// gives it back, for each of the flow's sites, and the page of the day.
#[tokio::test(start_paused = true)]
async fn a_turn_given_back_gives_back_the_breakers_trial() {
    let sites = ["a.example", "free.enforced.example"];
    let mut world = World::new(3, HOSTS);
    for site in sites {
        let rules = world.verdicts.breaker_rules(site);
        for _ in 0..rules.threshold {
            let now = world.now();
            world
                .backend
                .breaker_block(site, &rules, now)
                .await
                .unwrap();
        }
    }
    tokio::time::sleep(Duration::from_hours(3)).await;
    let (_, refused) = flow_turned_back(&world, Some(id(0))).await;
    assert_eq!(refused.reason.as_deref(), Some(SESSION_PERSONA_CONFLICT));
    for site in sites {
        let breaker = world.backend.breaker(site).unwrap();
        assert_eq!(breaker.trial_started_at, None, "{site}");
        let state = world.backend.domain_state(id(0), site).unwrap();
        assert_eq!(state.requests_today, 0, "{site}");
        // Nor did it ever ask: it is no reader of the site for it (F283).
        assert_eq!(state.last_request_at, None, "{site}");
        // The next fetch is the trial.
        let next = world
            .pipeline
            .fetch(FetchOrder {
                pin: Some(id(1)),
                ..get(&format!("https://{site}/b"))
            })
            .await
            .unwrap();
        assert_eq!(next.outcome, Outcome::Ok, "{site}: {:?}", next.reason);
    }
    world.shut_down().await;
}

/// The second review of #122: the persona that gave its turn back leaves
/// the site's one seat, which the request it was turned back from needs.
#[tokio::test(start_paused = true)]
async fn a_turn_given_back_gives_back_the_visitors_seat() {
    const PATIENT: &str = "defaults: { pacing: patient, active_hours: ignore }\n\
                           domains:\n  enforced.example: { robots: enforce }\n  \
                           free.enforced.example: { robots: ignore }\n";
    let mut world = World::new(3, PATIENT);
    let choosing = world.pipeline.choosing_scouts("enforced.example").await;
    let pipeline = world.pipeline.clone();
    let reading = tokio::spawn(async move {
        let order = FetchOrder {
            priority: Priority::Job,
            ..get("https://free.enforced.example/a")
        };
        pipeline.fetch(order).await.unwrap()
    });
    let host = "free.enforced.example";
    let first = loop {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let mut personas = (0..3).map(id);
        if let Some(one) = personas.find(|one| world.backend.domain_state(*one, host).is_some()) {
            break one;
        }
    };
    let turned_back = world.now();
    world
        .backend
        .set_scout("enforced.example", first, turned_back)
        .await
        .unwrap();
    drop(choosing);
    let report = reading.await.unwrap();
    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    assert_ne!(report.attempts[0].persona_id, Some(first));
    let waited = world.now() - turned_back;
    assert!(waited < Span::minutes(1), "it waited {waited}");
    world.shut_down().await;
}

/// F283: a flow's persona that became the scout of its second site leaves
/// the one seat of that site too, and that of the first, whose visit was to
/// begin with the flow: whoever makes the flow next waits for neither.
#[tokio::test(start_paused = true)]
async fn a_flow_turned_back_gives_back_the_seat_of_every_site() {
    const PATIENT: &str = "defaults: { pacing: patient, active_hours: ignore }\n\
                           domains:\n  enforced.example: { robots: enforce }\n  \
                           free.enforced.example: { robots: ignore }\n";
    for priority in [Priority::Sync, Priority::Job] {
        let mut world = World::new(3, PATIENT);
        let asked_at = world.now();
        let (scout, report) = flow_as(&world, None, priority).await;
        assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
        assert_eq!(report.attempts.len(), 1);
        assert_ne!(report.attempts[0].persona_id, Some(scout));
        let waited = report.attempts[0].started_at - asked_at;
        assert!(waited < Span::minutes(1), "{priority:?}: {waited}");
        world.shut_down().await;
    }
}

/// F264: a session for a site that enforces its file and has no scout is
/// opened once the site has one, another persona than the session's while
/// there is one.
#[tokio::test(start_paused = true)]
async fn a_site_that_enforces_its_file_has_its_scout_before_a_session_takes_a_persona() {
    let choose = async |world: &World, host: &str, reader: u8| {
        let choosing = world
            .pipeline
            .choosing_scouts(&kage_crawl::site::of_host(host))
            .await;
        world
            .pipeline
            .scout_for_session(&choosing, host, id(reader))
            .await
            .unwrap()
    };
    let has_read = |world: &World, number: u8| {
        world
            .backend
            .with_domain_state(id(number), "enforced.example", |state| {
                state.last_request_at = Some(common::noon());
            });
    };

    // Two personas: the other one, whichever the session would take, and
    // the same one for the next session, whoever that would take.
    for reader in 0..2 {
        let mut world = World::new(2, SITES);
        let other = Some(id(1 - reader));
        assert_eq!(choose(&world, "enforced.example", reader).await, other);
        assert_eq!(world.backend.scout_of("enforced.example"), other);
        assert_eq!(choose(&world, "enforced.example", 1 - reader).await, other);
        world.shut_down().await;
    }

    // Nobody but the session's own persona can ask: it does, and the
    // session is another's.
    let mut world = World::new(2, SITES);
    has_read(&world, 1);
    assert_eq!(choose(&world, "enforced.example", 0).await, Some(id(0)));
    world.shut_down().await;

    // A scout that is gone is followed by another.
    let mut world = World::new(3, SITES);
    let first = choose(&world, "enforced.example", 0).await.unwrap();
    world.backend.remove_persona(first);
    let next = choose(&world, "enforced.example", 0).await.unwrap();
    assert!(next != first && next != id(0), "{next}");
    world.shut_down().await;

    // Opening a session takes no other session's persona, and with nobody
    // who can ask the session is opened as before.
    let mut world = World::new(2, SITES);
    let ends = world.now() + Span::minutes(10);
    world.backend.put_session("enforced.example", id(1), ends);
    has_read(&world, 0);
    assert_eq!(choose(&world, "enforced.example", 0).await, None);
    world.shut_down().await;
    let mut alone = World::new(1, SITES);
    assert_eq!(choose(&alone, "enforced.example", 0).await, None);
    alone.shut_down().await;

    // A site that reports its file or leaves it alone is given no scout
    // for a session; the one it has is still named.
    let mut world = World::new(3, SITES);
    for host in ["reported.example", "quiet.example"] {
        assert_eq!(choose(&world, host, 0).await, None);
        assert_eq!(world.backend.scout_of(host), None);
        let new = world.pipeline.replace_scout(host).await.unwrap().unwrap();
        assert_eq!(choose(&world, host, 0).await, Some(new.scout));
    }
    world.shut_down().await;
}

/// Review of #113: the choice of a scout is held per site. A session
/// being opened for one site (which holds its site's choice while it is
/// stored) never holds up the choice of another site's scout, and holds up
/// its own site's until it is stored.
#[tokio::test(start_paused = true)]
async fn the_choice_of_one_sites_scout_never_waits_for_another_site() {
    let mut world = World::new(3, SITES);
    let held = world.pipeline.choosing_scouts("other.example").await;
    let chosen = tokio::time::timeout(
        Duration::from_secs(5),
        world.pipeline.replace_scout("enforced.example"),
    )
    .await
    .expect("another site's choice held this one up")
    .unwrap();
    assert!(chosen.is_some());
    drop(held);

    // Its own site's choice waits, and goes on once the guard is gone.
    let held = world.pipeline.choosing_scouts("enforced.example").await;
    let pipeline = world.pipeline.clone();
    let waiting = tokio::spawn(async move { pipeline.replace_scout("enforced.example").await });
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(!waiting.is_finished());
    drop(held);
    assert!(waiting.await.unwrap().unwrap().is_some());
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_persona_that_has_not_read_a_site_for_a_month_may_scout_it() {
    // Both personas read the site; one of them 29 days ago. Nobody asks.
    let mut world = World::new(2, SITES);
    robots_txt(&world, |url| file(url, 200, RULES));
    let read = |world: &World, number: u8, days: i64| {
        let at = world.now() - Span::days(days);
        world
            .backend
            .with_domain_state(id(number), "enforced.example", |state| {
                state.last_request_at = Some(at);
            });
    };
    read(&world, 0, 29);
    read(&world, 1, 1);
    let report = world
        .pipeline
        .fetch(get("https://enforced.example/a"))
        .await
        .unwrap();
    assert_eq!(report.reason.as_deref(), Some(ROBOTS_NO_SCOUT));
    assert_eq!(world.script.seen().len(), 0);
    world.shut_down().await;

    // A day later than that its reading is 30 days old
    // (`robots.scout_quarantine`): it may ask, and the other one reads.
    let mut world = World::new(2, SITES);
    robots_txt(&world, |url| file(url, 200, RULES));
    read(&world, 0, 30);
    read(&world, 1, 1);
    let report = world
        .pipeline
        .fetch(get("https://enforced.example/a"))
        .await
        .unwrap();
    assert_eq!(report.outcome, Outcome::Ok);
    let (files, pages) = asked(&world);
    assert_eq!(
        files,
        [("https://enforced.example/robots.txt".to_owned(), id(0))]
    );
    assert_eq!(pages[0].1, id(1));
    assert_eq!(world.backend.scout_of("enforced.example"), Some(id(0)));
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn the_operator_gives_a_site_whose_scout_is_not_ready_another_one() {
    let mut world = World::new(3, SITES);
    robots_txt(&world, |url| file(url, 200, RULES));
    let report = world
        .pipeline
        .fetch(get("https://enforced.example/a"))
        .await
        .unwrap();
    assert_eq!(report.outcome, Outcome::Ok);
    let first = world.backend.scout_of("enforced.example").unwrap();
    let reader = asked(&world).1[0].1;

    // The scout's proxy is down: nothing of another origin of the site is
    // fetched, for nobody else may ask it.
    let number = (0..3).find(|number| id(*number) == first).unwrap();
    world.backend.put_persona(
        common::persona(number, true),
        false,
        common::network(number),
    );
    let closed = world
        .pipeline
        .fetch(get("https://www.enforced.example/a"))
        .await
        .unwrap();
    assert_eq!(closed.outcome, Outcome::RobotsDenied);
    assert_eq!(closed.reason.as_deref(), Some(ROBOTS_UNAVAILABLE));
    // Nothing could be had of the file: never `allowed` (pool0-01).
    assert_eq!(closed.robots, Some(UNREACHABLE));

    // The operator gives the site another scout: neither the one it had
    // nor its reader. It asks from then on.
    let new = world
        .pipeline
        .replace_scout("enforced.example")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(new.previous, Some(first));
    assert_ne!(new.scout, first);
    assert_ne!(new.scout, reader);
    assert_eq!(world.backend.scout_of("enforced.example"), Some(new.scout));
    let open = world
        .pipeline
        .fetch(get("https://www.enforced.example/a"))
        .await
        .unwrap();
    assert_eq!(open.outcome, Outcome::Ok);
    let (files, pages) = asked(&world);
    assert_eq!(
        files.last(),
        Some(&(
            "https://www.enforced.example/robots.txt".to_owned(),
            new.scout
        ))
    );
    assert_ne!(pages.last().unwrap().1, new.scout);

    // Nobody else may ask now (the first scout is not ready, the third
    // persona reads): the site keeps the scout it has.
    assert_eq!(
        world
            .pipeline
            .replace_scout("enforced.example")
            .await
            .unwrap(),
        None
    );
    assert_eq!(world.backend.scout_of("enforced.example"), Some(new.scout));
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_crawl_is_told_what_is_known_and_reads_the_sitemaps_a_file_names() {
    let mut world = World::new(4, SITES);
    robots_txt(&world, |url| file(url, 200, RULES));
    let url = |text: &str| Url::parse(text).unwrap();
    let need = || ScoutNeed {
        readers: vec![id(0)],
        readers_needed: 2,
        priority: Priority::Job,
        patience: None,
        level: Level::Human,
    };
    let (_keep, stop) = never();

    // Before anybody asked, nothing speaks against a page, and nothing is
    // asked for by looking.
    let private = url("https://enforced.example/private/a");
    assert_eq!(
        world
            .pipeline
            .robots_peek(&private, RobotsWish::Policy)
            .await
            .unwrap(),
        Peek::Go
    );
    assert_eq!(world.script.seen().len(), 0);

    // A site whose policy leaves the file alone is not asked for it.
    assert_eq!(
        world
            .pipeline
            .robots_read(
                &url("https://quiet.example/"),
                RobotsWish::Policy,
                need(),
                stop.clone()
            )
            .await
            .unwrap(),
        RobotsRead::NotAsked
    );
    assert_eq!(world.script.seen().len(), 0);

    // The file is read by the site's scout, who is none of the crawl's
    // readers, and names the site's sitemaps.
    let read = world
        .pipeline
        .robots_read(&private, RobotsWish::Policy, need(), stop.clone())
        .await
        .unwrap();
    assert_eq!(
        read,
        RobotsRead::Read {
            found: true,
            sitemaps: vec!["https://enforced.example/map.xml".to_owned()],
        }
    );
    let (files, _) = asked(&world);
    assert_eq!(files.len(), 1);
    let scout = files[0].1;
    assert_ne!(scout, id(0));
    // Read again, nothing is asked.
    world
        .pipeline
        .robots_read(&private, RobotsWish::Policy, need(), stop.clone())
        .await
        .unwrap();
    assert_eq!(world.script.seen().len(), 1);

    // Now a crawl is told what the file disallows before it asks.
    let Peek::Denied(verdict) = world
        .pipeline
        .robots_peek(&private, RobotsWish::Policy)
        .await
        .unwrap()
    else {
        panic!("the address is disallowed");
    };
    assert_eq!(verdict.matched_rule.as_deref(), Some("Disallow: /private"));
    assert_eq!(
        world
            .pipeline
            .robots_peek(&url("https://enforced.example/open"), RobotsWish::Policy)
            .await
            .unwrap(),
        Peek::Go
    );
    // Where the file is only reported nothing is denied; a crawl that asks
    // to have it enforced is told.
    world
        .pipeline
        .robots_read(
            &url("https://reported.example/"),
            RobotsWish::Policy,
            need(),
            stop.clone(),
        )
        .await
        .unwrap();
    let reported = url("https://reported.example/private/a");
    assert_eq!(
        world
            .pipeline
            .robots_peek(&reported, RobotsWish::Policy)
            .await
            .unwrap(),
        Peek::Go
    );
    assert!(matches!(
        world
            .pipeline
            .robots_peek(&reported, RobotsWish::Enforce)
            .await
            .unwrap(),
        Peek::Denied(_)
    ));

    // The scout is the one who asks for the site's sitemaps too, whatever
    // the policy says of who may read the site; a page it would be sent
    // to read goes to somebody else.
    assert_eq!(
        world
            .pipeline
            .scout_for(
                &url("https://www.enforced.example/map.xml"),
                &[],
                1,
                Level::Human
            )
            .await
            .unwrap(),
        Some(scout)
    );
    let sitemap = FetchOrder {
        pin: Some(scout),
        scout: true,
        max_retries: Some(0),
        ..get("https://enforced.example/map.xml")
    };
    let report = finished(
        world
            .pipeline
            .fetch_for_job(RequestId::new(), sitemap, None, stop)
            .await
            .unwrap(),
    );
    assert_eq!(report.outcome, Outcome::Ok);
    assert_eq!(report.attempts[0].persona_id, Some(scout));
    assert_eq!(report.robots, None);
    for number in 0..8 {
        let page = world
            .pipeline
            .fetch(get(&format!("https://enforced.example/{number}")))
            .await
            .unwrap();
        assert_ne!(page.attempts[0].persona_id, Some(scout));
    }
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_scout_may_be_a_persona_the_policy_keeps_from_reading_the_site() {
    // Only Firefox reads the site, and every persona is a Chrome: nobody
    // reads it, and anybody may scout it.
    let rules = "defaults: { pacing: fast, active_hours: ignore }\n\
                 domains:\n  enforced.example: { robots: enforce, engines: [firefox] }\n";
    let mut world = World::new(2, rules);
    robots_txt(&world, |url| file(url, 200, RULES));

    let report = world
        .pipeline
        .fetch(get("https://enforced.example/a"))
        .await
        .unwrap();
    // The file was asked for, by a persona that costs the site no reader;
    // the page itself has nobody.
    let (files, pages) = asked(&world);
    assert_eq!((files.len(), pages.len()), (1, 0));
    assert_eq!(report.outcome, Outcome::ProviderError);
    assert_eq!(report.reason.as_deref(), Some("no_persona"));
    assert_eq!(report.robots, Some(allowed(Some(30.0))));
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_jobs_scout_is_a_jobs_request_and_waits_out_a_paused_site() {
    // Review of F109: the scout a job's page waits for runs as the job's
    // fetch does. A site that turned the first scout away is paused for six
    // hours by its breaker; an hour on, when the file may be asked for
    // again, the next scout's request is refused `domain_paused`. A job's
    // scout waits that out with the job: nothing of it is concluded, and the
    // page waits until the site is open again. Before, the scout's request
    // ended `provider_error` with a stored result, and the page waited for
    // a file nobody had asked for.
    let sites = "defaults: { pacing: fast, active_hours: ignore }\n\
                 domains:\n  enforced.example: { robots: enforce, breaker_threshold: 1, \
                 breaker_pause: 6h }\n";
    let mut world = World::new(4, sites);
    robots_txt(&world, |_| blocked(Outcome::Forbidden, 1.0));
    let first = world
        .pipeline
        .fetch(get("https://enforced.example/a"))
        .await
        .unwrap();
    assert_eq!(first.reason.as_deref(), Some(ROBOTS_UNAVAILABLE));
    let breaker = world.backend.breaker("enforced.example").unwrap();
    let reopens = breaker.paused_until.unwrap();
    assert!(reopens > world.now() + Span::hours(5), "{reopens}");

    tokio::time::sleep(Duration::from_mins(61)).await;
    let concluded = |world: &World| {
        let scouting: Vec<RequestId> = world
            .backend
            .requests()
            .into_iter()
            .filter(|request| request.url == "https://enforced.example/robots.txt")
            .map(|request| request.id)
            .collect();
        world
            .backend
            .records()
            .iter()
            .filter(|record| scouting.contains(&record.request_id))
            .count()
    };
    let before = concluded(&world);
    let (_keep, stop) = never();
    let waiting = world
        .pipeline
        .fetch_for_job(
            RequestId::new(),
            get("https://enforced.example/b"),
            None,
            stop,
        )
        .await
        .unwrap();
    let JobFetch::Deferred(deferred) = waiting else {
        panic!("the page did not wait: {waiting:?}");
    };
    assert_eq!(deferred.reason, Refusal::DomainPaused);
    assert_eq!(deferred.retry_at, Some(reopens));
    assert_eq!(
        concluded(&world),
        before,
        "the scout's request was concluded"
    );
    // Nobody asked the paused site for anything.
    let (files, pages) = asked(&world);
    assert_eq!((files.len(), pages.len()), (1, 0));
    world.shut_down().await;
}

/// What the plain client of level 0 brings back of a file: no page, the
/// body as the site sent it in what the http path fetched.
fn plain_file(url: &str, status: u16, body: &str) -> AttemptOutput {
    let mut output = file(url, status, body);
    output.page = None;
    output.fetched = Some(Box::new(Fetched {
        status,
        final_url: Url::parse(url).unwrap(),
        http_version: "http/1.1",
        headers: vec![Header {
            name: "content-type".to_owned(),
            value: "text/plain".to_owned(),
        }],
        body: body.as_bytes().to_vec().into(),
        truncated: false,
        hops: Vec::new(),
        downgraded: false,
        timing: Timing::default(),
        subresources: None,
        text_cache: kage_http::TextCache::default(),
    }));
    output
}

/// QA round one's api-01 and crawl-02 (F99): the file a level 0 request
/// asked for first was kept empty for a day, and `enforce` enforced
/// nothing at any level. It is kept as the site sent it: the plain client
/// asks for it once, a page it disallows is not asked for at level 0 or in
/// a browser, its `Crawl-delay` is kept, and a crawl reads its sitemaps.
#[tokio::test(start_paused = true)]
async fn a_robots_txt_a_plain_client_brought_is_kept_as_sent_and_enforced_at_every_level() {
    let mut world = World::new(4, SITES);
    world.script.when_plain(|job| {
        (job.url.path() == "/robots.txt").then(|| plain_file(job.url.as_str(), 200, RULES))
    });
    // A browser would bring back a file that allows everything: it is
    // never asked.
    robots_txt(&world, |url| file(url, 200, "User-agent: *\nAllow: /\n"));
    let plain = |path: &str| FetchOrder {
        level: Level::Plain,
        ..get(&format!("https://enforced.example{path}"))
    };

    let first = world.pipeline.fetch(plain("/private/a")).await.unwrap();
    assert_eq!(first.outcome, Outcome::RobotsDenied);
    assert_eq!(first.attempts, []);
    assert_eq!(
        first.robots,
        Some(RobotsVerdict {
            fetched: true,
            allowed: false,
            matched_rule: Some("Disallow: /private".to_owned()),
            crawl_delay: Some(30.0),
            url: None,
        })
    );
    let entry = world
        .backend
        .robots_entry("https://enforced.example")
        .unwrap();
    assert_eq!(entry.body.as_deref(), Some(RULES));
    assert_eq!(entry.status, Some(200));
    assert!(!entry.unreachable);

    // In a browser too, what the file disallows is not asked for, and no
    // browser asked for the file.
    let browser = world
        .pipeline
        .fetch(get("https://enforced.example/private/b"))
        .await
        .unwrap();
    assert_eq!(browser.outcome, Outcome::RobotsDenied);
    assert!(world.script.seen().is_empty());

    // What it allows is read, with its verdict, at the pace it asks for.
    let open = world.pipeline.fetch(plain("/a")).await.unwrap();
    assert_eq!(open.outcome, Outcome::Ok);
    assert_eq!(open.robots, Some(allowed(Some(30.0))));
    let next = world.pipeline.fetch(plain("/b")).await.unwrap();
    assert_eq!(next.outcome, Outcome::Ok);
    let paths: Vec<String> = world
        .script
        .plain_seen()
        .iter()
        .map(|seen| seen.job.url.path().to_owned())
        .collect();
    assert_eq!(paths, ["/robots.txt", "/a", "/b"]);
    let seen = world.script.plain_seen();
    let gap = seen[2].at - seen[1].at;
    assert!(gap >= Span::seconds(30), "{gap}");

    // A crawl at level 0 reads the sitemaps it names, from what is kept.
    let (_keep, stop) = never();
    let read = world
        .pipeline
        .robots_read(
            &Url::parse("https://enforced.example/").unwrap(),
            RobotsWish::Policy,
            ScoutNeed {
                readers: Vec::new(),
                readers_needed: 1,
                priority: Priority::Job,
                patience: None,
                level: Level::Plain,
            },
            stop,
        )
        .await
        .unwrap();
    assert_eq!(
        read,
        RobotsRead::Read {
            found: true,
            sitemaps: vec!["https://enforced.example/map.xml".to_owned()],
        }
    );
    assert_eq!(world.script.plain_seen().len(), 3);
    world.shut_down().await;
}

/// The `revalidated` field of every "a robots.txt was asked for" line
/// written while it is the thread's subscriber.
#[derive(Clone, Default)]
struct AskedLines(std::sync::Arc<std::sync::Mutex<Vec<bool>>>);

impl AskedLines {
    fn read(&self) -> Vec<bool> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

/// One line's message and `revalidated` field.
#[derive(Default)]
struct AskedLine {
    message: String,
    revalidated: Option<bool>,
}

impl tracing::field::Visit for AskedLine {
    fn record_bool(&mut self, field: &tracing::field::Field, value: bool) {
        if field.name() == "revalidated" {
            self.revalidated = Some(value);
        }
    }

    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.message = format!("{value:?}");
        }
    }
}

impl tracing::Subscriber for AskedLines {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        let mut line = AskedLine::default();
        event.record(&mut line);
        if line.message == "a robots.txt was asked for" {
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(line.revalidated.unwrap_or_default());
        }
    }

    fn enter(&self, _: &tracing::span::Id) {}

    fn exit(&self, _: &tracing::span::Id) {}
}

/// F209 (F90 at level 0, QA round C's tls level 0 check): a `304` to the
/// scout once the kept file expired keeps the file and its rules for
/// another day; before, the file was dropped and the site was
/// `robots_unavailable` for an hour. A 304 with nothing kept tells
/// nothing: a site that gives no other answer when asked once more has no
/// file to be had, and the log does not say it was revalidated (#73's
/// review).
#[tokio::test(start_paused = true)]
async fn a_304_to_the_scout_keeps_the_file_it_had_for_another_ttl() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU16, Ordering};

    let lines = AskedLines::default();
    let _lines = tracing::subscriber::set_default(lines.clone());
    // While one dispatcher is registered, tracing-core takes a callsite's
    // interest from the subscriber of the thread that reaches it first and
    // keeps it for every thread: a test running beside this one that writes
    // the line first, with no subscriber, would leave it off here. With a
    // second one alive every registration asks all of them.
    let _second = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
    let mut world = World::new(4, SITES);
    let answering = Arc::new(AtomicU16::new(200));
    let status = Arc::clone(&answering);
    world.script.when_plain(move |job| {
        (job.url.path() == "/robots.txt").then(|| match status.load(Ordering::SeqCst) {
            304 => plain_file(job.url.as_str(), 304, ""),
            code => plain_file(job.url.as_str(), code, RULES),
        })
    });
    let plain = |url: &str| FetchOrder {
        level: Level::Plain,
        ..get(url)
    };

    let first = world
        .pipeline
        .fetch(plain("https://enforced.example/private/a"))
        .await
        .unwrap();
    assert_eq!(first.outcome, Outcome::RobotsDenied);
    let kept = world
        .backend
        .robots_entry("https://enforced.example")
        .unwrap();

    // The kept answer runs out (a day, moved by up to a tenth) and the
    // site answers the scout 304.
    tokio::time::advance(Duration::from_hours(27)).await;
    assert!(world.now() > kept.expires_at);
    answering.store(304, Ordering::SeqCst);
    let again = world
        .pipeline
        .fetch(plain("https://enforced.example/private/b"))
        .await
        .unwrap();
    assert_eq!(again.outcome, Outcome::RobotsDenied, "{again:?}");
    assert_eq!(
        again
            .robots
            .as_ref()
            .and_then(|v| v.matched_rule.as_deref()),
        Some("Disallow: /private")
    );
    let renewed = world
        .backend
        .robots_entry("https://enforced.example")
        .unwrap();
    assert_eq!(renewed.body.as_deref(), Some(RULES));
    assert_eq!(renewed.status, Some(200));
    assert!(!renewed.unreachable);
    assert_eq!(renewed.fetched_at, world.now());
    assert!(renewed.expires_at - world.now() > Span::hours(21));
    let files: Vec<String> = world
        .script
        .plain_seen()
        .iter()
        .map(|seen| seen.job.url.as_str().to_owned())
        .collect();
    assert_eq!(
        files,
        [
            "https://enforced.example/robots.txt",
            "https://enforced.example/robots.txt"
        ]
    );

    // An origin with nothing kept: the 304 is no answer, nor is a second.
    let unknown = world
        .pipeline
        .fetch(plain("https://enforced.example:8443/a"))
        .await
        .unwrap();
    assert_eq!(unknown.reason.as_deref(), Some(ROBOTS_UNAVAILABLE));
    let none = world
        .backend
        .robots_entry("https://enforced.example:8443")
        .unwrap();
    assert!(none.unreachable);
    assert_eq!(none.status, Some(304));
    // Revalidated is the kept file's 304 only.
    assert_eq!(lines.read(), [false, true, false]);
    world.shut_down().await;
}

/// F90's second half, at level 0: a `304` with nothing kept that it could
/// be about has the file asked for once more, past the caches on the way.
/// What the second request brings is kept; a second `304` leaves the file
/// "unreachable" for the hour, there is no third request, and after the
/// hour both are made again: "unreachable" is nothing a `304` could be
/// about. One whose proxy failed asked the site nothing, and nothing is
/// kept of either.
#[tokio::test(start_paused = true)]
async fn a_304_with_nothing_kept_is_asked_once_more_past_the_caches() {
    /// Each request for the file of `origin`: the caller's headers it had.
    fn asked_of(world: &World, origin: &str) -> Vec<Vec<(String, String)>> {
        world
            .script
            .plain_seen()
            .iter()
            .filter(|seen| seen.job.url.as_str() == format!("{origin}/robots.txt"))
            .map(|seen| seen.job.headers.clone())
            .collect()
    }

    let mut world = World::new(4, SITES);
    world.script.when_plain(|job| {
        (job.url.path() == "/robots.txt").then(|| {
            // The cache in front of the first origin answers what it is
            // not told to ask for again; the second one's never does.
            // The way to the third one's breaks at the second request, and
            // the fourth one has no file.
            if job.url.port() == Some(8445) && !job.headers.is_empty() {
                plain_file(job.url.as_str(), 404, "")
            } else if job.url.port() == Some(8444) && !job.headers.is_empty() {
                AttemptOutput::failed(Outcome::ProviderError, "proxy_failed", Courtesy::NotTheSite)
            } else if job.url.port() == Some(8443) || job.headers.is_empty() {
                plain_file(job.url.as_str(), 304, "")
            } else {
                plain_file(job.url.as_str(), 200, RULES)
            }
        })
    });
    let plain = |url: &str| FetchOrder {
        level: Level::Plain,
        ..get(url)
    };
    let past_caches = vec![
        ("Cache-Control".to_owned(), "no-cache".to_owned()),
        ("Pragma".to_owned(), "no-cache".to_owned()),
    ];

    let origin = "https://enforced.example";
    for path in ["/private/a", "/private/b"] {
        let report = world
            .pipeline
            .fetch(plain(&format!("{origin}{path}")))
            .await
            .unwrap();
        assert_eq!(report.outcome, Outcome::RobotsDenied, "{report:?}");
    }
    let kept = world.backend.robots_entry(origin).unwrap();
    assert_eq!(kept.body.as_deref(), Some(RULES));
    assert_eq!((kept.status, kept.unreachable), (Some(200), false));
    assert_eq!(asked_of(&world, origin), [vec![], past_caches.clone()]);

    let origin = "https://enforced.example:8443";
    for path in ["/a", "/b"] {
        let report = world
            .pipeline
            .fetch(plain(&format!("{origin}{path}")))
            .await
            .unwrap();
        assert_eq!(report.reason.as_deref(), Some(ROBOTS_UNAVAILABLE));
    }
    let none = world.backend.robots_entry(origin).unwrap();
    assert_eq!((none.status, none.unreachable), (Some(304), true));
    let twice = [vec![], past_caches.clone()];
    assert_eq!(asked_of(&world, origin), twice);
    tokio::time::advance(Duration::from_hours(2)).await;
    assert!(world.now() > none.expires_at);
    let report = world
        .pipeline
        .fetch(plain(&format!("{origin}/c")))
        .await
        .unwrap();
    assert_eq!(report.reason.as_deref(), Some(ROBOTS_UNAVAILABLE));
    assert_eq!(asked_of(&world, origin), [twice.clone(), twice].concat());

    let origin = "https://enforced.example:8444";
    let report = world
        .pipeline
        .fetch(plain(&format!("{origin}/a")))
        .await
        .unwrap();
    assert_eq!(report.reason.as_deref(), Some(ROBOTS_UNAVAILABLE));
    assert!(world.backend.robots_entry(origin).is_none());
    assert_eq!(asked_of(&world, origin), [vec![], past_caches.clone()]);

    let origin = "https://enforced.example:8445";
    let report = world
        .pipeline
        .fetch(plain(&format!("{origin}/a")))
        .await
        .unwrap();
    assert_eq!(report.outcome, Outcome::Ok, "{report:?}");
    let none = world.backend.robots_entry(origin).unwrap();
    assert_eq!((none.status, none.unreachable), (Some(404), false));
    assert_eq!(asked_of(&world, origin), [vec![], past_caches]);
    world.shut_down().await;
}

/// F90's second half is level 0's: in the scout's browser a `304` with
/// nothing kept is "unreachable" at the first, and nothing more is asked.
#[tokio::test(start_paused = true)]
async fn a_304_in_the_scouts_browser_is_not_asked_about_again() {
    let mut world = World::new(4, SITES);
    robots_txt(&world, |url| file(url, 304, ""));
    let origin = "https://enforced.example";

    let report = world
        .pipeline
        .fetch(get(&format!("{origin}/a")))
        .await
        .unwrap();

    assert_eq!(report.reason.as_deref(), Some(ROBOTS_UNAVAILABLE));
    let none = world.backend.robots_entry(origin).unwrap();
    assert_eq!((none.status, none.unreachable), (Some(304), true));
    assert_eq!(world.script.urls(), [format!("{origin}/robots.txt")]);
    assert!(world.script.plain_seen().is_empty());
    world.shut_down().await;
}

/// A flow at level 3 through the given addresses, one `goto` each.
fn flow_through(urls: &[&str]) -> FetchOrder {
    let actions: Vec<FlowAction> = urls
        .iter()
        .map(|url| FlowAction::Goto {
            human: None,
            timeout_ms: None,
            url: (*url).to_owned(),
        })
        .collect();
    FetchOrder {
        level: Level::Human,
        flow: Some(FlowPlan {
            actions,
            typos: false,
        }),
        ..FetchOrder::get(Url::parse(urls[0]).unwrap(), Priority::Sync)
    }
}

/// A flow a click took to a site whose file is kept as unreachable
/// reports it as a fetch of that address would: not allowed (F186 with
/// QA round three's level0-04; found in the review of round four's
/// pool0-01). It said `allowed: true`.
#[tokio::test(start_paused = true)]
async fn a_flow_that_ended_where_the_file_could_not_be_had_is_not_allowed_there() {
    let mut world = World::new(4, SITES);
    robots_txt(&world, |_| server_error(503));
    // The site's file is asked for once and kept as unreachable.
    let refused = world
        .pipeline
        .fetch(get("https://down.enforced.example/a"))
        .await
        .unwrap();
    assert_eq!(refused.reason.as_deref(), Some(ROBOTS_UNAVAILABLE));
    assert_eq!(refused.robots, Some(UNREACHABLE));

    world.script.then(page_with(
        "https://down.enforced.example/clicked",
        &serde_json::json!({}),
    ));
    let clicked = world
        .pipeline
        .fetch(flow_through(&["https://free.example/start"]))
        .await
        .unwrap();
    assert_eq!(clicked.outcome, Outcome::Ok, "{:?}", clicked.reason);
    let ended = Url::parse("https://down.enforced.example/clicked").unwrap();
    assert_eq!(clicked.robots, Some(UNREACHABLE.about(&ended)));
    // Nothing more was asked of the file.
    assert_eq!(asked(&world).0.len(), 1);
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn every_goto_of_a_flow_meets_the_file_of_its_own_address() {
    let mut world = World::new(4, SITES);
    robots_txt(&world, |url| file(url, 200, RULES));
    // The verdict says which address it is about: none the flow's result
    // would name otherwise.
    let disallowed = |url: &str| RobotsVerdict {
        fetched: true,
        allowed: false,
        matched_rule: Some("Disallow: /private".to_owned()),
        crawl_delay: Some(30.0),
        url: Some(url.to_owned()),
    };

    // A later goto to what the enforced file disallows, on the flow's own
    // site: nothing of the flow is asked for, and the result names the
    // rule of that address (jobs-05).
    let same_site = world
        .pipeline
        .fetch(flow_through(&[
            "https://enforced.example/landing",
            "https://enforced.example/private/later",
        ]))
        .await
        .unwrap();
    assert_eq!(same_site.outcome, Outcome::RobotsDenied);
    assert!(same_site.attempts.is_empty() && same_site.persona.is_none());
    assert_eq!(
        same_site.robots,
        Some(disallowed("https://enforced.example/private/later"))
    );
    let (_, pages) = asked(&world);
    assert_eq!(pages, []);

    // The same from a site whose file nobody asks for: the later site's
    // own policy enforces its file.
    let other_site = world
        .pipeline
        .fetch(flow_through(&[
            "https://free.example/start",
            "https://enforced.example/private/second",
        ]))
        .await
        .unwrap();
    assert_eq!(other_site.outcome, Outcome::RobotsDenied);
    assert_eq!(other_site.attempts.len(), 0);
    assert_eq!(
        other_site.robots,
        Some(disallowed("https://enforced.example/private/second"))
    );
    // The later site named with its root dot is the same site (F104): its
    // file, asked for once, disallows the address.
    let dotted = world
        .pipeline
        .fetch(flow_through(&[
            "https://free.example/start",
            "https://enforced.example./private/third",
        ]))
        .await
        .unwrap();
    assert_eq!(dotted.outcome, Outcome::RobotsDenied);
    assert_eq!(dotted.attempts.len(), 0);
    assert_eq!(
        dotted.robots,
        Some(disallowed("https://enforced.example/private/third"))
    );
    let (files, pages) = asked(&world);
    assert_eq!(
        files
            .iter()
            .map(|(url, _)| url.as_str())
            .collect::<Vec<_>>(),
        ["https://enforced.example/robots.txt"]
    );
    assert_eq!(pages, []);

    // A flow whose every address the files allow runs, in one attempt, by
    // a persona that is the scout of none of its sites. It ends on the
    // later site.
    world.script.then(page_with(
        "https://enforced.example/open",
        &serde_json::json!({}),
    ));
    let allowed_flow = world
        .pipeline
        .fetch(flow_through(&[
            "https://free.example/start",
            "https://enforced.example/open",
        ]))
        .await
        .unwrap();
    assert_eq!(
        allowed_flow.outcome,
        Outcome::Ok,
        "{:?}",
        allowed_flow.reason
    );
    let [attempt] = allowed_flow.attempts.as_slice() else {
        panic!("one attempt, not {:?}", allowed_flow.attempts);
    };
    assert_ne!(
        attempt.persona_id,
        world.backend.scout_of("enforced.example")
    );
    // Its result reports the verdict of the address it ended on, under
    // that site's policy, with its `Crawl-delay`; not the first site's,
    // whose file nobody asks for (F186, flows-01). The later site's file
    // was asked for once.
    let ended = Url::parse("https://enforced.example/open").unwrap();
    assert_eq!(allowed_flow.robots, Some(allowed(Some(30.0)).about(&ended)));
    let (files, pages) = asked(&world);
    assert_eq!(files.len(), 1);
    assert_eq!(pages.len(), 1);

    // A flow a click took to what the later site's file disallows (a
    // click is no `goto`, and nothing stopped it): its result never says
    // the address is allowed.
    world.script.then(page_with(
        "https://enforced.example/private/clicked",
        &serde_json::json!({}),
    ));
    let clicked = world
        .pipeline
        .fetch(flow_through(&["https://free.example/start"]))
        .await
        .unwrap();
    assert_eq!(clicked.outcome, Outcome::Ok, "{:?}", clicked.reason);
    let verdict = clicked.robots.unwrap();
    assert!(verdict.fetched && !verdict.allowed, "{verdict:?}");
    assert_eq!(verdict.matched_rule.as_deref(), Some("Disallow: /private"));
    // One that ended where it began reports its own address's.
    let stayed = world
        .pipeline
        .fetch(flow_through(&["https://free.example/start"]))
        .await
        .unwrap();
    assert_eq!(stayed.robots, Some(UNASKED));
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_scouts_own_request_is_no_refusal_of_the_callers() {
    // F67, the review of #123: the page whose file its scout could not ask
    // for is one refusal, `robots_unavailable`; the scout's request, which
    // the planner turned away, is none of the caller's.
    let counted = counted::Counted::default();
    let _recording = metrics::set_default_local_recorder(&counted);
    let mut world = World::new(3, SITES);
    robots_txt(&world, |url| file(url, 200, RULES));
    let report = world
        .pipeline
        .fetch(get("https://enforced.example/a"))
        .await
        .unwrap();
    assert_eq!(report.outcome, Outcome::Ok);
    let scout = world.backend.scout_of("enforced.example").unwrap();
    let number = (0..3).find(|number| id(*number) == scout).unwrap();
    world.backend.put_persona(
        common::persona(number, true),
        false,
        common::network(number),
    );
    assert_eq!(counted.all("kage_scheduler_refusals_total"), 0);

    let closed = world
        .pipeline
        .fetch(get("https://www.enforced.example/a"))
        .await
        .unwrap();

    assert_eq!(closed.reason.as_deref(), Some(ROBOTS_UNAVAILABLE));
    assert_eq!(closed.attempts.len(), 0);
    assert_eq!(
        counted.of("kage_scheduler_refusals_total{reason=\"robots_unavailable\"}"),
        1
    );
    assert_eq!(counted.all("kage_scheduler_refusals_total"), 1);
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_request_refused_for_its_persona_being_the_scout_is_counted_once() {
    // The review of #123, L1: `session_persona_conflict` is a refusal
    // without an attempt like the others.
    let counted = counted::Counted::default();
    let _recording = metrics::set_default_local_recorder(&counted);
    let mut world = World::new(4, SITES);
    robots_txt(&world, |url| file(url, 200, RULES));
    let first = world
        .pipeline
        .fetch(get("https://enforced.example/a"))
        .await
        .unwrap();
    assert_eq!(first.outcome, Outcome::Ok);
    let scout = world.backend.scout_of("enforced.example").unwrap();
    tokio::time::sleep(Duration::from_secs(31)).await;

    let pinned = world
        .pipeline
        .fetch(FetchOrder {
            pin: Some(scout),
            ..get("https://enforced.example/b")
        })
        .await
        .unwrap();

    assert_eq!(pinned.reason.as_deref(), Some(SESSION_PERSONA_CONFLICT));
    assert_eq!(
        counted.of("kage_scheduler_refusals_total{reason=\"session_persona_conflict\"}"),
        1
    );
    assert_eq!(counted.all("kage_scheduler_refusals_total"), 1);
    world.shut_down().await;
}
