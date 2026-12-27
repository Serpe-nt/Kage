//! A persona on the address of a former plain exit (spec §25, F74): the
//! entry of a plain exit was given a country, and its proxy carries a
//! persona from then on. The sites the exit served know the address as a
//! program's, and that persona reads nothing of them, on any way there is
//! to a page: as a request's own choice, as a session's persona, on a later
//! site of a flow, after a redirect, or as the site's scout.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::time::Duration;

use common::{World, blocked, id};
use kage_browser::contract::FlowAction;
use kage_core::domain::{Engine, Level};
use kage_core::ids::{PersonaId, ProxyId};
use kage_core::outcome::Outcome;
use kage_core::schedule::planner::Coming;
use kage_core::schedule::queue::Priority;
use kage_scheduler::{Backend, FetchOrder, FlowPlan, SESSION_PERSONA_CONFLICT};
use url::Url;

/// Every site read at any hour.
const SITES: &str = "defaults: { pacing: fast, active_hours: ignore, retries: 3 }\n\
                     domains: {}\n";

fn get(level: Level, url: &str) -> FetchOrder {
    FetchOrder {
        level,
        ..FetchOrder::get(Url::parse(url).unwrap(), Priority::Sync)
    }
}

/// A flow through two addresses.
fn flow(first: &str, second: &str) -> FetchOrder {
    let goto = |url: &str| FlowAction::Goto {
        human: None,
        timeout_ms: None,
        url: url.to_owned(),
    };
    FetchOrder {
        flow: Some(FlowPlan {
            actions: vec![goto(first), goto(second)],
            typos: false,
        }),
        ..get(Level::Human, first)
    }
}

/// The site served at level 0 by an exit that carries a persona by now is
/// read by everybody else, at every level, whatever they come to.
#[tokio::test(start_paused = true)]
async fn a_site_is_never_read_from_the_address_that_was_its_plain_exit() {
    for level in [Level::Emulated, Level::Fast, Level::Human] {
        let mut world = World::new(2, SITES);
        let former = world.persona_on_former_exit_of("shop.example", 9).await;
        // Two are turned away, and there is nobody left but the one that
        // may not: the request ends with what it reached.
        world.script.then(blocked(Outcome::Forbidden, 1.0));
        world.script.then(blocked(Outcome::Forbidden, 1.0));
        let report = world
            .pipeline
            .fetch(get(level, "https://www.shop.example/a"))
            .await
            .unwrap();
        assert_eq!(report.outcome, Outcome::Forbidden, "{level:?}");
        let mut read = world.script.personas();
        read.sort();
        assert_eq!(read, [id(0), id(1)], "{level:?}");
        assert!(!read.contains(&former));

        // It reads what the exit never served.
        let elsewhere = FetchOrder {
            pin: Some(former),
            ..get(level, "https://news.example/a")
        };
        let report = world.pipeline.fetch(elsewhere).await.unwrap();
        assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
        assert_eq!(report.attempts[0].persona_id, Some(former));
        world.shut_down().await;
    }
}

/// A session never moves: pinned to that persona it reads nothing of the
/// site, and nothing of a flow that comes to it.
#[tokio::test(start_paused = true)]
async fn a_session_on_the_address_of_a_sites_former_exit_reads_nothing_there() {
    let mut world = World::new(2, SITES);
    let former = world.persona_on_former_exit_of("shop.example", 9).await;
    for order in [
        get(Level::Human, "https://shop.example/a"),
        flow("https://news.example/1", "https://shop.example/2"),
    ] {
        let order = FetchOrder {
            pin: Some(former),
            ..order
        };
        let report = world.pipeline.fetch(order).await.unwrap();
        assert_eq!(report.reason.as_deref(), Some(SESSION_PERSONA_CONFLICT));
        assert_eq!(report.attempts, []);
    }
    assert!(world.script.seen().is_empty());
    let shop = Url::parse("https://www.shop.example./x").unwrap();
    assert_eq!(
        world.pipeline.former_exits_at(&shop).await.unwrap(),
        [former]
    );
    let news = Url::parse("https://news.example/x").unwrap();
    assert_eq!(world.pipeline.former_exits_at(&news).await.unwrap(), []);

    // Without a session a flow that comes to the site goes to another.
    let report = world
        .pipeline
        .fetch(flow("https://news.example/1", "https://shop.example/2"))
        .await
        .unwrap();
    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    assert_ne!(report.attempts[0].persona_id, Some(former));
    world.shut_down().await;
}

/// The persona is never the site's scout, which asks for its sitemap in a
/// browser: not on the operator's word either, with nobody else to ask.
#[tokio::test(start_paused = true)]
async fn the_address_of_a_former_exit_never_scouts_the_site() {
    let mut world = World::new(0, SITES);
    world.persona_on_former_exit_of("shop.example", 9).await;
    let chosen = world.pipeline.replace_scout("shop.example").await;
    assert!(chosen.unwrap().is_none());
    let sitemap = Url::parse("https://shop.example/sitemap.xml").unwrap();
    for level in [Level::Plain, Level::Human] {
        let scout = world.pipeline.scout_for(&sitemap, &[], 1, level).await;
        assert_eq!(scout.unwrap(), None, "{level:?}");
    }
    assert_eq!(world.backend.scout_of("shop.example"), None);
    world.shut_down().await;

    // Of any other site it may be, and somebody else of this one.
    let mut world = World::new(2, SITES);
    let former = world.persona_on_former_exit_of("shop.example", 9).await;
    for _ in 0..3 {
        let chosen = world.pipeline.replace_scout("shop.example").await;
        assert_ne!(chosen.unwrap().unwrap().scout, former);
    }
    world.shut_down().await;
}

/// A site only that persona could read, of all there are or of those a
/// request may have: the request ends with the reason, and a job's page
/// does not wait for what never comes.
#[tokio::test(start_paused = true)]
async fn a_site_nobody_else_can_read_is_refused_with_the_reason() {
    let mut world = World::new(0, SITES);
    let former = world.persona_on_former_exit_of("shop.example", 9).await;
    for level in [Level::Emulated, Level::Fast, Level::Human] {
        let report = world
            .pipeline
            .fetch(get(level, "https://shop.example/a"))
            .await
            .unwrap();
        assert_eq!(report.outcome, Outcome::ProviderError, "{level:?}");
        assert_eq!(report.reason.as_deref(), Some("known_as_plain_exit"));
        assert_eq!(report.retry_at, None);
        assert_eq!(report.attempts, []);
    }
    // Somebody else is still to be made: worth asking again (F659).
    world.backend.set_coming(vec![Coming {
        engine: Engine::Chromium,
        country: None,
        level_one: true,
        not_before: None,
    }]);
    let report = world
        .pipeline
        .fetch(get(Level::Human, "https://shop.example/a"))
        .await
        .unwrap();
    assert_eq!(report.reason.as_deref(), Some("no_persona"));
    assert!(report.retry_at.is_some());
    world.backend.set_coming(Vec::new());
    assert!(world.script.seen().is_empty());
    // Level 0 needs no persona's page; another site is read as ever.
    let elsewhere = get(Level::Human, "https://news.example/a");
    let report = world.pipeline.fetch(elsewhere).await.unwrap();
    assert_eq!(report.attempts[0].persona_id, Some(former));
    world.shut_down().await;
}

/// The other order: a persona read the site, and its proxy's entry lost its
/// country. The proxy is a plain exit from then on, and never that site's:
/// another is, or the site has none of the pool's own.
#[tokio::test(start_paused = true)]
async fn an_address_a_persona_read_a_site_from_never_becomes_its_plain_exit() {
    let mut world = World::new(1, SITES);
    let report = world
        .pipeline
        .fetch(get(Level::Human, "https://www.shop.example/a"))
        .await
        .unwrap();
    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    let read = common::persona(0, true).proxy_id;
    world.backend.remove_persona(id(0));
    world.backend.put_plain_exit(read, true);

    let plain = |url: &str| get(Level::Plain, url);
    let report = world
        .pipeline
        .fetch(plain("https://shop.example/b"))
        .await
        .unwrap();
    assert_eq!(report.reason.as_deref(), Some("plain_exit_unavailable"));
    assert_eq!(world.backend.site_exit_of("shop.example"), None);
    assert!(world.script.plain_seen().is_empty());

    // It serves every other site, and another exit this one.
    let elsewhere = plain("https://news.example/a");
    world.pipeline.fetch(elsewhere).await.unwrap();
    assert_eq!(world.backend.site_exit_of("news.example"), Some(read));
    let other = ProxyId::new();
    world.backend.put_plain_exit(other, true);
    let report = world
        .pipeline
        .fetch(plain("https://shop.example/b"))
        .await
        .unwrap();
    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    assert_eq!(world.backend.site_exit_of("shop.example"), Some(other));
    world.shut_down().await;
}

/// A browser without an http profile is nobody at level 1, and one the
/// caller set aside is nobody at all: the reason stays the true one.
#[tokio::test(start_paused = true)]
async fn a_persona_that_could_never_serve_the_request_hides_no_reason() {
    let mut world = World::new(0, SITES);
    let browser_only = common::persona(0, false);
    world
        .backend
        .put_persona(browser_only, true, common::network(0));
    world.persona_on_former_exit_of("shop.example", 9).await;
    let url = "https://shop.example/a";
    let aside = FetchOrder {
        exclude: vec![id(0)],
        ..get(Level::Human, url)
    };
    for order in [get(Level::Emulated, url), aside] {
        let report = world.pipeline.fetch(order).await.unwrap();
        assert_eq!(report.reason.as_deref(), Some("known_as_plain_exit"));
    }
    assert!(world.script.seen().is_empty());
    let read = world.pipeline.fetch(get(Level::Human, url)).await.unwrap();
    assert_eq!(read.attempts[0].persona_id, Some(id(0)));
    world.shut_down().await;
}

/// A vendor moves the site's plain exit to the address of a persona. One
/// that read the site loses it the exit; one that did not is kept from the
/// site from the first use on, and not before: an exit that carries nothing
/// was seen by nobody.
#[tokio::test(start_paused = true)]
async fn an_exit_moved_to_a_personas_address_is_weighed_before_it_is_used() {
    let mut world = World::new(2, SITES);
    let read = world
        .pipeline
        .fetch(FetchOrder {
            pin: Some(id(0)),
            ..get(Level::Human, "https://shop.example/a")
        })
        .await
        .unwrap();
    assert_eq!(read.outcome, Outcome::Ok, "{:?}", read.reason);
    let proxy_of = |number: u8| common::persona(number, true).proxy_id;
    let exit = ProxyId::new();
    world.backend.put_plain_exit(exit, true);
    let kept = async || {
        let sites = ["shop.example".to_owned()];
        world.backend.former_exits(&sites).await.unwrap()
    };
    let plain = || get(Level::Plain, "https://shop.example/b");
    world.pipeline.fetch(plain()).await.unwrap();
    assert_eq!(world.backend.site_exit_of("shop.example"), Some(exit));

    // To the address of one that never read the site, while it carries
    // nothing: nothing is sent, and nobody is kept from anything.
    world.backend.put_plain_exit(exit, false);
    world.backend.move_plain_exit(exit, proxy_of(1));
    let waits = world.pipeline.fetch(plain()).await.unwrap();
    assert_eq!(waits.reason.as_deref(), Some("plain_exit_unavailable"));
    assert_eq!(kept().await, []);
    world.backend.put_plain_exit(exit, true);
    let sent = world.pipeline.fetch(plain()).await.unwrap();
    assert_eq!(sent.outcome, Outcome::Ok, "{:?}", sent.reason);
    assert_eq!(kept().await, [("shop.example".to_owned(), id(1))]);

    // To the address of the one that did.
    let sent = world.script.plain_seen().len();
    world.backend.move_plain_exit(exit, proxy_of(0));
    let report = world.pipeline.fetch(plain()).await.unwrap();
    assert_eq!(report.reason.as_deref(), Some("plain_exit_unavailable"));
    assert_eq!(world.backend.site_exit_of("shop.example"), None);
    assert_eq!(world.script.plain_seen().len(), sent);
    world.shut_down().await;
}

/// An exit chosen by a version that did not look at who had read the site:
/// it is weighed though it is on record, and loses the site.
#[tokio::test(start_paused = true)]
async fn an_exit_on_record_is_weighed_as_well() {
    let mut world = World::new(1, SITES);
    let url = "https://shop.example/a";
    world.pipeline.fetch(get(Level::Human, url)).await.unwrap();
    let exit = ProxyId::new();
    world.backend.put_plain_exit(exit, true);
    world
        .backend
        .move_plain_exit(exit, common::persona(0, true).proxy_id);
    let at = world
        .backend
        .set_site_exit("shop.example", exit, jiff::Timestamp::now());
    at.await.unwrap();
    assert!(world.backend.met_exit("shop.example", exit).await.unwrap());
    let report = world.pipeline.fetch(get(Level::Plain, url)).await.unwrap();
    assert_eq!(report.reason.as_deref(), Some("plain_exit_unavailable"));
    assert_eq!(world.backend.site_exit_of("shop.example"), None);
    assert!(world.script.plain_seen().is_empty());
    world.shut_down().await;
}

/// The exit is moved while a request of level 0 waits for the site's one
/// place: the turn is given back, and nothing leaves by the exit.
#[tokio::test(start_paused = true)]
async fn an_exit_moved_while_a_request_waits_is_looked_at_again() {
    let mut world = World::new(
        1,
        "defaults: { pacing: patient, active_hours: ignore }\ndomains: {}\n",
    );
    let url = "https://shop.example/a";
    world.pipeline.fetch(get(Level::Human, url)).await.unwrap();
    let exit = ProxyId::new();
    world.backend.put_plain_exit(exit, true);
    world.script.takes(Duration::from_secs(20));
    let ask = || {
        let pipeline = world.pipeline.clone();
        tokio::spawn(async move { pipeline.fetch(get(Level::Plain, url)).await.unwrap() })
    };
    let first = ask();
    tokio::time::sleep(Duration::from_secs(1)).await;
    let waiting = ask();
    tokio::time::sleep(Duration::from_secs(1)).await;
    // The first is under way, the second waits for it.
    assert_eq!(world.script.plain_seen().len(), 1);
    assert!(!first.is_finished() && !waiting.is_finished());
    let reader = common::persona(0, true).proxy_id;
    world.backend.move_plain_exit(exit, reader);

    assert_eq!(first.await.unwrap().outcome, Outcome::Ok);
    let report = waiting.await.unwrap();
    assert_eq!(report.reason.as_deref(), Some("plain_exit_unavailable"));
    assert_eq!(report.attempts, []);
    assert_eq!(world.script.plain_seen().len(), 1);
    world.shut_down().await;
}

/// The last request of a persona is written down while its proxy, a plain
/// exit by now, is chosen for the site: the second look sees it, the choice
/// is taken back, and nothing is sent.
#[tokio::test(start_paused = true)]
async fn a_reader_that_shows_up_with_the_choice_takes_it_back() {
    let mut world = World::new(1, SITES);
    let url = "https://shop.example/a";
    world.pipeline.fetch(get(Level::Human, url)).await.unwrap();
    let exit = ProxyId::new();
    world.backend.put_plain_exit(exit, true);
    let reader = common::persona(0, true).proxy_id;
    world.backend.move_plain_exit_when_chosen(exit, reader);
    let report = world.pipeline.fetch(get(Level::Plain, url)).await.unwrap();
    assert_eq!(report.reason.as_deref(), Some("plain_exit_unavailable"));
    assert_eq!(world.backend.site_exit_of("shop.example"), None);
    assert!(world.script.plain_seen().is_empty());
    world.shut_down().await;
}

/// A redirect that led to such a site: the attempts after it are made by
/// others, and by nobody when nobody else is left.
#[tokio::test(start_paused = true)]
async fn after_a_redirect_to_the_site_that_persona_makes_no_attempt() {
    let mut world = World::new(1, SITES);
    world.script.when(|job| {
        (job.url.host_str() == Some("news.example")).then(|| {
            let mut output = blocked(Outcome::Forbidden, 1.0);
            output.final_url = Some("https://shop.example/landed".to_owned());
            output.redirects = vec![job.url.to_string()];
            output
        })
    });
    world.script.takes(Duration::from_secs(20));
    let pipeline = world.pipeline.clone();
    let reading = tokio::spawn(async move {
        let order = get(Level::Emulated, "https://news.example/a");
        pipeline.fetch(order).await.unwrap()
    });
    // The first persona is on its way when the other comes.
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(world.script.personas(), [id(0)]);
    world.persona_on_former_exit_of("shop.example", 9).await;

    let report = reading.await.unwrap();
    assert_eq!(report.outcome, Outcome::Forbidden, "{:?}", report.reason);
    assert_eq!(world.script.personas(), [id(0)]);
    world.shut_down().await;
}

/// The persona is made while a request for the site waits for its turn:
/// the request goes to the one it would have waited for.
#[tokio::test(start_paused = true)]
async fn a_persona_made_while_a_request_waits_does_not_serve_it() {
    let mut world = World::new(1, SITES);
    world.script.takes(Duration::from_secs(40));
    let pipeline = world.pipeline.clone();
    let busy = tokio::spawn(async move {
        let order = get(Level::Human, "https://news.example/a");
        pipeline.fetch(order).await.unwrap()
    });
    tokio::time::sleep(Duration::from_secs(2)).await;
    let pipeline = world.pipeline.clone();
    let waiting = tokio::spawn(async move {
        let order = get(Level::Human, "https://shop.example/a");
        pipeline.fetch(order).await.unwrap()
    });
    tokio::time::sleep(Duration::from_secs(2)).await;
    let former = world.persona_on_former_exit_of("shop.example", 9).await;

    let report = waiting.await.unwrap();
    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    let readers: Vec<Option<PersonaId>> = report
        .attempts
        .iter()
        .map(|attempt| attempt.persona_id)
        .collect();
    assert_eq!(readers, [Some(id(0))]);
    // A turn that was given back leaves nothing on the persona's day.
    let state = world.backend.domain_state(former, "shop.example");
    assert!(state.is_none_or(|state| state.requests_today == 0));
    busy.await.unwrap();
    world.shut_down().await;
}

/// A plain exit whose address a persona read the site from is never the
/// site's: the site waits for another that is down, and leaves by its scout
/// where there is no other.
#[tokio::test(start_paused = true)]
async fn a_site_waits_for_no_exit_that_can_never_be_its_own() {
    let mut world = World::new(3, SITES);
    let url = "https://shop.example/a";
    let read = world.pipeline.fetch(get(Level::Human, url)).await.unwrap();
    let reader = read.attempts[0].persona_id.unwrap();
    let number = (0..3).find(|number| id(*number) == reader).unwrap();
    world.backend.remove_persona(reader);
    let known = common::persona(number, true).proxy_id;
    world.backend.put_plain_exit(known, true);
    let down = ProxyId::new();
    world.backend.put_plain_exit(down, false);

    let waits = world.pipeline.fetch(get(Level::Plain, url)).await.unwrap();
    assert_eq!(waits.reason.as_deref(), Some("plain_exit_unavailable"));
    assert_eq!(world.backend.scout_of("shop.example"), None);
    assert!(world.script.plain_seen().is_empty());

    world.backend.release_plain_exit(down);
    let read = world.pipeline.fetch(get(Level::Plain, url)).await.unwrap();
    assert_eq!(read.outcome, Outcome::Ok, "{:?}", read.reason);
    assert!(world.backend.scout_of("shop.example").is_some());
    assert_eq!(world.backend.site_exit_of("shop.example"), None);
    world.shut_down().await;
}
