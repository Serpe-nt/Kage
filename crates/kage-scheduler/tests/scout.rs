//! A site's scout (spec §14, §25), with a scripted executor on a paused
//! clock: who is chosen, who never is, and what keeps the scout from
//! reading the site's pages.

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

use common::{World, blocked, file, id};
use jiff::SignedDuration;
use kage_browser::contract::FlowAction;
use kage_core::domain::Level;
use kage_core::ids::{ApiKeyId, PersonaId, ProxyId};
use kage_core::outcome::Outcome;
use kage_core::schedule::queue::Priority;
use kage_scheduler::{
    Arrival, Backend as _, FetchOrder, FetchReport, FlowPlan, PlainRoute, SESSION_PERSONA_CONFLICT,
};
use url::Url;

/// Every site read at any hour, one page after the other.
const SITES: &str = "defaults: { pacing: fast, active_hours: ignore }\ndomains: {}\n";

const SITEMAP: &str = "https://shop.example/sitemap.xml";

fn get(url: &str) -> FetchOrder {
    FetchOrder {
        level: Level::Human,
        ..FetchOrder::get(Url::parse(url).unwrap(), Priority::Sync)
    }
}

/// A page asked for by a plain client, which leaves by the proxy of the
/// site's scout: the pool of these tests has no plain exit of its own.
fn plain(url: &str) -> FetchOrder {
    FetchOrder {
        level: Level::Plain,
        ..get(url)
    }
}

/// The scout a crawl gets for the site's sitemap at `level`, beside
/// `readers`.
async fn asker(world: &World, readers: &[PersonaId], level: Level) -> Option<PersonaId> {
    let url = Url::parse(SITEMAP).unwrap();
    let scout = world.pipeline.scout_for(&url, readers, 1, level).await;
    scout.unwrap()
}

/// The site's sitemap as a crawl has it asked for by `scout`.
fn sitemap(scout: PersonaId) -> FetchOrder {
    FetchOrder {
        pin: Some(scout),
        scout: true,
        arrival: Some(Arrival::Typed),
        ..get(SITEMAP)
    }
}

/// The proxy of a persona of the world.
fn proxy_of(scout: PersonaId) -> ProxyId {
    (0..4)
        .map(|number| common::persona(number, true))
        .find(|persona| persona.id == scout)
        .unwrap()
        .proxy_id
}

/// The pages asked for so far in a browser, and who asked for each.
fn asked(world: &World) -> Vec<(String, PersonaId)> {
    world
        .script
        .seen()
        .into_iter()
        .map(|seen| (seen.job.url.to_string(), seen.job.persona.id))
        .collect()
}

/// The scout asks for the sitemap and never for a page; the store remembers
/// it once the pipeline looks again (`RECHECK`).
#[tokio::test(start_paused = true)]
async fn a_scout_asks_for_the_sitemap_and_reads_none_of_the_sites_pages() {
    let mut world = World::new(2, SITES);
    world
        .script
        .when(|job| (job.url.path() == "/sitemap.xml").then(|| file(SITEMAP, 200, "<urlset/>")));
    let scout = asker(&world, &[], Level::Human).await.unwrap();
    assert_eq!(world.backend.scout_of("shop.example"), Some(scout));
    let read = world.pipeline.fetch(sitemap(scout)).await.unwrap();
    assert_eq!(read.outcome, Outcome::Ok, "{:?}", read.reason);

    for path in ["a", "b", "c"] {
        let url = format!("https://www.shop.example/{path}");
        let page = world.pipeline.fetch(get(&url)).await.unwrap();
        assert_eq!(page.outcome, Outcome::Ok, "{:?}", page.reason);
        assert_ne!(page.attempts[0].persona_id, Some(scout), "{path}");
        tokio::time::sleep(Duration::from_secs(31)).await;
    }
    // It asked the site for something, and keeps its place all the same.
    assert_eq!(asker(&world, &[], Level::Human).await, Some(scout));
    world.shut_down().await;
}

/// QA round four's pool0-04: a session pinned to the site's scout read
/// the site as a person, from the address its level 0 leaves by. The
/// pipeline keeps the scout out of a pinned request too: nobody may
/// serve it, and nothing of the site is asked. (The API refuses such a
/// request before it begins: `409 session_persona_conflict`,
/// `site.scout`.)
#[tokio::test(start_paused = true)]
async fn a_request_pinned_to_the_sites_scout_reads_nothing_of_it() {
    let mut world = World::new(4, SITES);
    let scout = asker(&world, &[], Level::Human).await.unwrap();
    let address = Url::parse("https://www.shop.example/x").unwrap();
    assert_eq!(
        world.pipeline.scout_at(&address).await.unwrap(),
        Some(scout)
    );
    let elsewhere = Url::parse("https://other.example/x").unwrap();
    assert_eq!(world.pipeline.scout_at(&elsewhere).await.unwrap(), None);

    // Long after the desk forgot whom it asked (`RECHECK`): the store
    // remembers, and the course learns it.
    tokio::time::sleep(Duration::from_secs(31)).await;
    let before = world.script.seen().len();
    let pinned = world
        .pipeline
        .fetch(FetchOrder {
            pin: Some(scout),
            ..get("https://shop.example/b")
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
            ..flow_through(&["https://free.example/start", "https://shop.example/later"])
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
            ..get("https://shop.example/c")
        })
        .await
        .unwrap();
    assert_eq!(read.outcome, Outcome::Ok, "{:?}", read.reason);
    assert_eq!(read.attempts[0].persona_id, Some(reader));
    world.shut_down().await;
}

/// The site that turned its scout away is not asked by it again before the
/// cooldown is over: a crawl goes without the sitemap.
#[tokio::test(start_paused = true)]
async fn a_scout_that_is_turned_away_cools_down_like_any_persona() {
    let mut world = World::new(4, SITES);
    let scout = asker(&world, &[], Level::Human).await.unwrap();
    let url = Url::parse(SITEMAP).unwrap();
    assert_eq!(
        world.pipeline.scout_barred(scout, &url).await.unwrap(),
        None
    );
    world
        .script
        .when(|_| Some(blocked(Outcome::Forbidden, 1.0)));

    let report = world.pipeline.fetch(sitemap(scout)).await.unwrap();
    assert_eq!(report.outcome, Outcome::Forbidden);
    // Asked once: a file that did not come is not asked for from another
    // address.
    assert_eq!(asked(&world), [(SITEMAP.to_owned(), scout)]);
    // The site refused one of our addresses: it cools down for the site,
    // and the block counts on the site's breaker.
    let state = world.backend.domain_state(scout, "shop.example").unwrap();
    assert!(
        state
            .cooldown_until
            .is_some_and(|until| until > world.now())
    );
    assert_eq!(state.last_outcome, Some(Outcome::Forbidden));
    assert_eq!(
        world.pipeline.scout_barred(scout, &url).await.unwrap(),
        state.cooldown_until
    );
    assert!(world.backend.breaker("shop.example").is_some());
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn nobody_scouts_a_site_that_every_persona_reads() {
    // One persona: it reads, so it cannot ask.
    let mut alone = World::new(1, SITES);
    for level in [Level::Plain, Level::Human] {
        assert_eq!(asker(&alone, &[], level).await, None, "{level:?}");
    }
    assert_eq!(alone.backend.scout_of("shop.example"), None);
    alone.shut_down().await;

    // Three personas that have all read a page of the site.
    let mut world = World::new(3, SITES);
    for number in 0..3 {
        world
            .backend
            .with_domain_state(id(number), "www.shop.example", |state| {
                state.last_request_at = Some(common::noon());
            });
    }
    assert_eq!(asker(&world, &[], Level::Human).await, None);

    // A fourth persona that never read it can ask, unless the crawl is
    // about to read with it.
    world
        .backend
        .put_persona(common::persona(3, true), true, common::network(3));
    assert_eq!(asker(&world, &[id(3)], Level::Human).await, None);
    assert_eq!(asker(&world, &[], Level::Human).await, Some(id(3)));
    world.shut_down().await;
}

/// QA round four's F248: a session opened for a host of a site reads it
/// as a person, so its persona never becomes the site's scout while the
/// session is open, neither when a crawl needs one nor on the operator's
/// word. A session that ended, or one for another site, keeps nobody out.
#[tokio::test(start_paused = true)]
async fn a_persona_whose_session_is_open_for_a_site_never_scouts_it() {
    // Whichever of the two holds the session, the other one asks.
    for holder in 0..2 {
        let other = Some(id(1 - holder));
        let mut world = World::new(2, SITES);
        let ends = world.now() + SignedDuration::from_mins(10);
        world
            .backend
            .put_session("www.shop.example", id(holder), ends);
        assert_eq!(asker(&world, &[], Level::Human).await, other);
        world.shut_down().await;

        // The operator's word, before anybody read the site.
        let mut world = World::new(2, SITES);
        let ends = world.now() + SignedDuration::from_mins(10);
        world
            .backend
            .put_session("www.shop.example", id(holder), ends);
        let new = world.pipeline.replace_scout("shop.example").await.unwrap();
        assert_eq!(new.map(|new| new.scout), other, "the session of {holder}");
        // Nobody else may ask: the scout it had and the session's persona
        // are all there is.
        let again = world.pipeline.replace_scout("shop.example").await.unwrap();
        assert_eq!(again, None);
        assert_eq!(world.backend.scout_of("shop.example"), other);
        world.shut_down().await;
    }

    // A session that ended, or one for another site, changes nothing: the
    // scout is the one drawn without them, whoever holds them.
    let mut drawn = Vec::new();
    for holder in 0..2 {
        let mut world = World::new(2, SITES);
        let now = world.now();
        for (host, ends) in [
            ("shop.example", now - SignedDuration::from_secs(1)),
            ("notshop.example", now + SignedDuration::from_mins(10)),
            ("other.example", now + SignedDuration::from_mins(10)),
        ] {
            world.backend.put_session(host, id(holder), ends);
        }
        drawn.push(asker(&world, &[], Level::Human).await.unwrap());
        world.shut_down().await;
    }
    assert_eq!(drawn[0], drawn[1]);
}

/// Holds a session for `host` on each of `personas`.
fn hold(world: &World, host: &str, personas: std::ops::Range<u8>) {
    for number in personas {
        let ends = world.now() + SignedDuration::from_mins(10);
        world.backend.put_session(host, id(number), ends);
    }
}

/// F264 and the review of #122: level 0 leaves by the scout's proxy where
/// the pool has no plain exit of its own, so a site whose every persona is
/// in a session was closed to it for every key. When nobody else may ask,
/// the persona of a session does, whichever of the site's hosts the session
/// is for, and its address serves the site from there on.
#[tokio::test(start_paused = true)]
async fn sessions_never_leave_a_sites_level_0_without_an_address() {
    for host in ["shop.example", "www.shop.example"] {
        let mut world = World::new(3, SITES);
        hold(&world, host, 0..3);
        for path in ["a", "b", "c"] {
            let page = plain(&format!("https://shop.example/{path}"));
            let report = world.pipeline.fetch(page).await.unwrap();
            assert_eq!(report.outcome, Outcome::Ok, "{host}: {:?}", report.reason);
        }
        let exit = proxy_of(world.backend.scout_of("shop.example").unwrap());
        let seen = world.script.plain_seen();
        assert_eq!(seen.len(), 3);
        for seen in seen {
            assert_eq!(seen.job.route, PlainRoute::Pool(exit), "{host}");
        }
        world.shut_down().await;
    }

    // One of them free of sessions is taken before any that has one.
    let mut world = World::new(3, SITES);
    hold(&world, "shop.example", 0..2);
    assert_eq!(asker(&world, &[], Level::Plain).await, Some(id(2)));
    // The scout is retired while every other persona has a session.
    world.backend.remove_persona(id(2));
    let next = asker(&world, &[], Level::Plain).await.unwrap();
    assert!([id(0), id(1)].contains(&next), "{next}");
    world.shut_down().await;

    // A persona whose session is reading a page of the site right now has
    // read it: another session's persona asks, whoever the reader is.
    for reader in 0..3 {
        let mut world = World::new(3, SITES);
        hold(&world, "www.shop.example", 0..3);
        world.script.takes(Duration::from_mins(1));
        let pipeline = world.pipeline.clone();
        let reading = tokio::spawn(async move {
            let order = FetchOrder {
                pin: Some(id(reader)),
                ..get("https://www.shop.example/a")
            };
            pipeline.fetch(order).await.unwrap()
        });
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert!(!reading.is_finished());
        let scout = asker(&world, &[], Level::Plain).await.unwrap();
        assert_ne!(scout, id(reader));
        assert_eq!(reading.await.unwrap().outcome, Outcome::Ok);
        world.shut_down().await;
    }

    // Whoever read the site may not ask, with a session or without.
    let mut world = World::new(3, SITES);
    hold(&world, "shop.example", 0..3);
    for number in 0..3 {
        world
            .backend
            .with_domain_state(id(number), "shop.example", |state| {
                state.last_request_at = Some(common::noon());
            });
    }
    assert_eq!(asker(&world, &[], Level::Plain).await, None);
    world.shut_down().await;

    // A sitemap closes nothing: no session loses its persona for one.
    let mut world = World::new(3, SITES);
    hold(&world, "shop.example", 0..3);
    assert_eq!(asker(&world, &[], Level::Human).await, None);
    assert_eq!(world.backend.scout_of("shop.example"), None);
    world.shut_down().await;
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
        let order = plain(&format!("https://shop.example/{path}"));
        tokio::spawn(async move { pipeline.fetch(order).await.unwrap() })
    };
    let first = ask("a");
    tokio::time::sleep(Duration::from_secs(1)).await;
    let waiting = ask("b");
    tokio::time::sleep(Duration::from_secs(1)).await;
    // The first is under way, the second waits for it.
    assert_eq!(world.script.plain_seen().len(), 1);
    let new = world.pipeline.replace_scout("shop.example").await;
    let new = new.unwrap().unwrap();
    let before = new.previous.unwrap();

    assert_eq!(first.await.unwrap().outcome, Outcome::Ok);
    assert_eq!(waiting.await.unwrap().outcome, Outcome::Ok);
    let routes: Vec<PlainRoute> = world
        .script
        .plain_seen()
        .iter()
        .map(|seen| seen.job.route)
        .collect();
    assert_eq!(
        routes,
        [before, new.scout].map(|scout| PlainRoute::Pool(proxy_of(scout)))
    );
    world.shut_down().await;
}

/// Review of #122: the key with the most sessions for a site gives its
/// scout where it has a persona to itself.
#[tokio::test(start_paused = true)]
async fn the_key_with_the_most_sessions_for_a_site_gives_its_scout() {
    let scout_of = async |sessions: &[(ApiKeyId, u8)]| {
        let mut world = World::new(3, SITES);
        for (key, number) in sessions {
            let ends = world.now() + SignedDuration::from_mins(10);
            world
                .backend
                .put_session_of(*key, "www.shop.example", id(*number), ends);
        }
        let scout = asker(&world, &[], Level::Plain).await.unwrap();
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
        let ends = world.now() + SignedDuration::from_mins(10);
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

/// The second and third reviews of #122: where level 0 leaves by a plain
/// exit of the pool's own nobody needs a scout, and neither a crawl that asks
/// for a sitemap nor a fetch chooses one, though every persona is in a
/// session.
#[tokio::test(start_paused = true)]
async fn a_plain_exit_of_the_pools_own_needs_no_scout() {
    let mut world = World::new(3, SITES);
    let needs = async |level| world.pipeline.needs_scout("shop.example", level).await;
    assert!(needs(Level::Plain).await.unwrap());
    let exit = ProxyId::new();
    world.backend.put_plain_exit(exit, true);
    hold(&world, "shop.example", 0..3);
    assert_eq!(asker(&world, &[], Level::Plain).await, None);
    assert!(!needs(Level::Plain).await.unwrap());
    // A browser asks for it as a persona, and that is the scout.
    assert!(needs(Level::Human).await.unwrap());

    let page = plain("https://shop.example/a");
    let report = world.pipeline.fetch(page).await.unwrap();
    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    assert_eq!(world.backend.scout_of("shop.example"), None);
    let seen = world.script.plain_seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].job.route, PlainRoute::Pool(exit));
    world.shut_down().await;
}

/// The third review of #122: under `egress.mode: direct` the plain client
/// leaves from the host, so level 0 needs no scout, and a site whose every
/// persona is in a session is read at level 0 without taking one of them.
#[tokio::test(start_paused = true)]
async fn level_0_from_the_host_takes_no_session_for_a_scout() {
    const DIRECT: &[(&str, &str)] = &[("KAGE__EGRESS__MODE", "direct")];
    let mut world = World::with(3, true, SITES, DIRECT);
    hold(&world, "shop.example", 0..3);
    let needed = world.pipeline.needs_scout("shop.example", Level::Plain);
    assert!(!needed.await.unwrap());
    assert_eq!(asker(&world, &[], Level::Plain).await, None);
    let page = plain("https://shop.example/a");
    let report = world.pipeline.fetch(page).await.unwrap();
    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    assert_eq!(world.backend.scout_of("shop.example"), None);
    let seen = world.script.plain_seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].job.route, PlainRoute::Host);
    world.shut_down().await;
}

/// Review of #122: on the operator's word a site whose scout is not ready
/// gets one from a session, and one whose scout is ready does not.
#[tokio::test(start_paused = true)]
async fn the_operator_gets_a_scout_from_a_session() {
    let mut world = World::new(3, SITES);
    hold(&world, "other.example", 0..3);
    let none = world.pipeline.replace_scout("other.example").await.unwrap();
    assert_eq!(none.expect("the operator got no scout").previous, None);

    hold(&world, "www.shop.example", 0..2);
    let replace = async || world.pipeline.replace_scout("shop.example").await.unwrap();
    assert_eq!(replace().await.unwrap().scout, id(2));
    // Ready: no session's persona is taken in its place.
    assert_eq!(replace().await, None);
    world
        .backend
        .put_persona(common::persona(2, true), false, common::network(2));
    let new = replace().await.expect("nobody took the scout's place");
    assert_eq!(new.previous, Some(id(2)));
    assert!([id(0), id(1)].contains(&new.scout));
    let read = world
        .pipeline
        .fetch(plain("https://www.shop.example/a"))
        .await
        .unwrap();
    assert_eq!(read.outcome, Outcome::Ok, "{:?}", read.reason);
    world.shut_down().await;
}

/// Waits until `count` attempts are under way or made.
async fn until_asked(world: &World, count: usize) {
    while world.script.seen().len() < count {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The pages of the site and the hosts below it that its scout was sent to
/// read.
fn read_by_the_scout(world: &World) -> Vec<(String, PersonaId)> {
    let scout = world.backend.scout_of("shop.example");
    asked(world)
        .into_iter()
        .filter(|(page, by)| page.contains("shop.example") && Some(*by) == scout)
        .collect()
}

/// Review of #122: a fetch that waited for its turn was no reader yet, so
/// its persona could become the site's scout and then read its page. The
/// scout is looked at again when the turn comes: a session's request is
/// refused, and nothing of it leaves.
#[tokio::test(start_paused = true)]
async fn a_session_whose_persona_became_the_scout_while_it_waited_reads_nothing() {
    for reader in 0..3 {
        let mut world = World::new(3, SITES);
        // The reader's key has the most sessions: its persona is taken.
        let (many, few) = (ApiKeyId::new(), ApiKeyId::new());
        for number in 0..3 {
            let key = if number == reader { many } else { few };
            for _ in 0..if number == reader { 3 } else { 1 } {
                let ends = world.now() + SignedDuration::from_mins(10);
                world
                    .backend
                    .put_session_of(key, "free.shop.example", id(number), ends);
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
        let waiting = pinned("https://free.shop.example/a");
        tokio::time::sleep(Duration::from_secs(2)).await;
        let other = world
            .pipeline
            .fetch(plain("https://shop.example/a"))
            .await
            .unwrap();
        assert_eq!(other.outcome, Outcome::Ok);
        assert_eq!(busy.await.unwrap().outcome, Outcome::Ok);
        assert_eq!(world.backend.scout_of("shop.example"), Some(id(reader)));
        let refused = waiting.await.unwrap();
        assert_eq!(refused.outcome, Outcome::ProviderError);
        assert_eq!(refused.reason.as_deref(), Some(SESSION_PERSONA_CONFLICT));
        assert_eq!(refused.attempts, []);
        assert_eq!(read_by_the_scout(&world), []);
        // The page it did not read is not one of its day.
        let counted = world
            .backend
            .with_domain_state(id(reader), "free.shop.example", |state| {
                state.requests_today
            });
        assert_eq!(counted, 0);
        // It keeps its place, though the turn it gave back left it among
        // the site's readers.
        let url = Url::parse("https://shop.example/b").unwrap();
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
    let mut probe = World::new(3, SITES);
    let drawn = probe.pipeline.replace_scout("shop.example").await;
    let scout = drawn.unwrap().unwrap().scout;
    probe.shut_down().await;

    let mut world = World::new(3, SITES);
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
            ..get("https://free.shop.example/a")
        };
        pipeline.fetch(order).await.unwrap()
    });
    tokio::time::sleep(Duration::from_secs(2)).await;
    let new = world.pipeline.replace_scout("shop.example").await;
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
    let mut world = World::new(3, SITES);
    let choosing = world.pipeline.choosing_scouts("shop.example").await;
    let pipeline = world.pipeline.clone();
    let reading = tokio::spawn(async move {
        let order = FetchOrder {
            pin: Some(id(0)),
            ..get("https://free.shop.example/a")
        };
        pipeline.fetch(order).await.unwrap()
    });
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(asked(&world), []);
    // The choice was made without the reader.
    let now = world.now();
    world
        .backend
        .set_scout("shop.example", id(0), now)
        .await
        .unwrap();
    drop(choosing);
    let refused = reading.await.unwrap();
    assert_eq!(refused.reason.as_deref(), Some(SESSION_PERSONA_CONFLICT));
    assert_eq!(asked(&world), []);
    world.shut_down().await;
}

/// A flow over `a.example` and `free.shop.example`, whose persona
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
    let choosing = world.pipeline.choosing_scouts("shop.example").await;
    let goto = |url: &str| FlowAction::Goto {
        human: None,
        timeout_ms: None,
        url: url.to_owned(),
    };
    let order = FetchOrder {
        pin,
        flow: Some(FlowPlan {
            actions: ["https://a.example/1", "https://free.shop.example/2"]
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
            let state = world.backend.domain_state(*persona, "free.shop.example");
            state.is_some()
        })
        .expect("no turn was granted");
    let now = world.now();
    world
        .backend
        .set_scout("shop.example", turned_back, now)
        .await
        .unwrap();
    drop(choosing);
    (turned_back, reading.await.unwrap())
}

/// The second review of #122: the scouts of a flow's later sites are
/// looked at again too when its turn comes.
#[tokio::test(start_paused = true)]
async fn a_flow_is_turned_back_for_the_scout_of_a_later_site() {
    let mut world = World::new(3, SITES);
    let (_, refused) = flow_turned_back(&world, Some(id(0))).await;
    assert_eq!(refused.reason.as_deref(), Some(SESSION_PERSONA_CONFLICT));
    assert_eq!(refused.attempts, []);
    assert!(world.script.seen().is_empty());
    world.shut_down().await;

    let mut world = World::new(3, SITES);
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
    let sites = ["a.example", "free.shop.example"];
    let mut world = World::new(3, SITES);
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
    const PATIENT: &str = "defaults: { pacing: patient, active_hours: ignore }\ndomains: {}\n";
    let mut world = World::new(3, PATIENT);
    let choosing = world.pipeline.choosing_scouts("shop.example").await;
    let pipeline = world.pipeline.clone();
    let reading = tokio::spawn(async move {
        let order = FetchOrder {
            priority: Priority::Job,
            ..get("https://free.shop.example/a")
        };
        pipeline.fetch(order).await.unwrap()
    });
    let host = "free.shop.example";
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
        .set_scout("shop.example", first, turned_back)
        .await
        .unwrap();
    drop(choosing);
    let report = reading.await.unwrap();
    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
    assert_ne!(report.attempts[0].persona_id, Some(first));
    let waited = world.now() - turned_back;
    assert!(waited < SignedDuration::from_mins(1), "it waited {waited}");
    world.shut_down().await;
}

/// F283: a flow's persona that became the scout of its second site leaves
/// the one seat of that site too, and that of the first, whose visit was to
/// begin with the flow: whoever makes the flow next waits for neither.
#[tokio::test(start_paused = true)]
async fn a_flow_turned_back_gives_back_the_seat_of_every_site() {
    const PATIENT: &str = "defaults: { pacing: patient, active_hours: ignore }\ndomains: {}\n";
    for priority in [Priority::Sync, Priority::Job] {
        let mut world = World::new(3, PATIENT);
        let asked_at = world.now();
        let (scout, report) = flow_as(&world, None, priority).await;
        assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.reason);
        assert_eq!(report.attempts.len(), 1);
        assert_ne!(report.attempts[0].persona_id, Some(scout));
        let waited = report.attempts[0].started_at - asked_at;
        assert!(
            waited < SignedDuration::from_mins(1),
            "{priority:?}: {waited}"
        );
        world.shut_down().await;
    }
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
        world.pipeline.replace_scout("shop.example"),
    )
    .await
    .expect("another site's choice held this one up")
    .unwrap();
    assert!(chosen.is_some());
    drop(held);

    // Its own site's choice waits, and goes on once the guard is gone.
    let held = world.pipeline.choosing_scouts("shop.example").await;
    let pipeline = world.pipeline.clone();
    let waiting = tokio::spawn(async move { pipeline.replace_scout("shop.example").await });
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(!waiting.is_finished());
    drop(held);
    assert!(waiting.await.unwrap().unwrap().is_some());
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_persona_that_has_not_read_a_site_for_a_month_may_scout_it() {
    // Both personas read the site, one of them yesterday; the other may ask
    // once its reading is 30 days old (`egress.scout_quarantine`).
    for (days, scout) in [(29, None), (30, Some(id(0)))] {
        let mut world = World::new(2, SITES);
        for (number, days) in [(0, days), (1, 1)] {
            let at = world.now() - SignedDuration::from_hours(days * 24);
            world
                .backend
                .with_domain_state(id(number), "shop.example", |state| {
                    state.last_request_at = Some(at);
                });
        }
        assert_eq!(asker(&world, &[], Level::Human).await, scout, "{days}");
        assert_eq!(world.backend.scout_of("shop.example"), scout);
        world.shut_down().await;
    }
}

#[tokio::test(start_paused = true)]
async fn the_operator_gives_a_site_whose_scout_is_not_ready_another_one() {
    let mut world = World::new(3, SITES);
    let first = asker(&world, &[], Level::Plain).await.unwrap();
    let page = get("https://shop.example/a");
    let read = world.pipeline.fetch(page).await.unwrap();
    let reader = read.attempts[0].persona_id.unwrap();
    assert_ne!(reader, first);

    // The scout's proxy is down: level 0 has no address to leave by, for
    // nobody else's is it.
    let number = (0..3).find(|number| id(*number) == first).unwrap();
    world.backend.put_persona(
        common::persona(number, true),
        false,
        common::network(number),
    );
    let page = plain("https://shop.example/b");
    let closed = world.pipeline.fetch(page.clone()).await.unwrap();
    assert_eq!(closed.reason.as_deref(), Some("plain_exit_unavailable"));

    // The operator gives the site another scout: neither the one it had
    // nor its reader. Level 0 leaves by its proxy from then on.
    let new = world.pipeline.replace_scout("shop.example").await.unwrap();
    let new = new.unwrap();
    assert_eq!(new.previous, Some(first));
    assert!(![first, reader].contains(&new.scout));
    let open = world.pipeline.fetch(page).await.unwrap();
    assert_eq!(open.outcome, Outcome::Ok, "{:?}", open.reason);
    let seen = world.script.plain_seen();
    let exit = PlainRoute::Pool(proxy_of(new.scout));
    assert_eq!(seen.last().unwrap().job.route, exit);

    // Nobody else may ask now (the first scout is not ready, the third
    // persona reads): the site keeps the scout it has.
    let again = world.pipeline.replace_scout("shop.example").await.unwrap();
    assert_eq!(again, None);
    assert_eq!(world.backend.scout_of("shop.example"), Some(new.scout));
    world.shut_down().await;
}

#[tokio::test(start_paused = true)]
async fn a_scout_may_be_a_persona_the_policy_keeps_from_reading_the_site() {
    // Only Firefox reads the site, and every persona is a Chrome: nobody
    // reads it, and anybody may scout it.
    let rules = "defaults: { pacing: fast, active_hours: ignore }\n\
                 domains:\n  shop.example: { engines: [firefox] }\n";
    let mut world = World::new(2, rules);
    let scout = asker(&world, &[], Level::Human).await.unwrap();
    let file = world.pipeline.fetch(sitemap(scout)).await.unwrap();
    assert_eq!(file.outcome, Outcome::Ok, "{:?}", file.reason);
    // The page itself has nobody.
    let page = get("https://shop.example/a");
    let report = world.pipeline.fetch(page).await.unwrap();
    assert_eq!(report.outcome, Outcome::ProviderError);
    assert_eq!(report.reason.as_deref(), Some("no_persona"));
    assert_eq!(asked(&world), [(SITEMAP.to_owned(), scout)]);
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

#[tokio::test(start_paused = true)]
async fn a_request_refused_for_its_persona_being_the_scout_is_counted_once() {
    // The review of #123, L1: `session_persona_conflict` is a refusal
    // without an attempt like the others.
    let counted = counted::Counted::default();
    let _recording = metrics::set_default_local_recorder(&counted);
    let mut world = World::new(4, SITES);
    let scout = asker(&world, &[], Level::Human).await.unwrap();
    tokio::time::sleep(Duration::from_secs(31)).await;

    let pinned = world
        .pipeline
        .fetch(FetchOrder {
            pin: Some(scout),
            ..get("https://shop.example/b")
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

/// Nor is a scout needed, or chosen, while every plain exit of the pool's own
/// is down: the plain client waits for one, for a sitemap as for a page.
#[tokio::test(start_paused = true)]
async fn a_plain_exit_that_is_down_makes_nobody_a_scout() {
    let mut world = World::new(3, SITES);
    world.backend.put_plain_exit(ProxyId::new(), false);
    let needed = world.pipeline.needs_scout("shop.example", Level::Plain);
    assert!(!needed.await.unwrap());
    assert_eq!(asker(&world, &[], Level::Plain).await, None);
    let file = world.pipeline.fetch(plain(SITEMAP)).await.unwrap();
    assert_eq!(file.reason.as_deref(), Some("plain_exit_unavailable"));
    assert_eq!(world.backend.scout_of("shop.example"), None);
    assert!(world.script.plain_seen().is_empty());
    world.shut_down().await;
}
