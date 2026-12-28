//! Crawls (spec §13, §16.6): `POST /v1/jobs` with `type: crawl` and what
//! follows from it, over the router of `kage serve` and the scheduler's
//! lab, with the job worker running as `kage serve` runs it. The site is
//! served to the http path by the lab's site and to the browser path by
//! the mock sidecar, which keeps a tab per context and says how it got to
//! every page.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use axum::http::{Method, StatusCode};
use common::sched::lab::{FAST, HIDDEN, OnFlow};
use common::sched::proxy::TestProxy;
use common::{Api, Background, SITE, request};
use jiff::Timestamp;
use kage_core::config::Config;
use kage_core::domain::{KeyLimits, Scope};
use kage_core::duration::HumanDuration;
use kage_core::ids::{ApiKeyId, JobId, RequestId};
use kage_core::persona::place::{utc_day, utc_midnight};
use kage_core::schedule::breaker::BreakerRules;
use kage_scheduler::Backend;
use serde_json::{Value, json};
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

/// One page of the test site.
#[derive(Debug, Clone)]
struct Leaf {
    path: &'static str,
    /// What the page says: 400 words nobody else says, unless told.
    text: String,
    /// Links in the text, in order.
    links: Vec<&'static str>,
    /// Links in the navigation.
    menu: Vec<&'static str>,
    /// Links no reader can see.
    hidden: Vec<&'static str>,
}

/// Words that are the page's own: two pages made of them are far apart.
fn words(name: &str) -> String {
    (0..400)
        .map(|n| format!("{name}{n}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn leaf(path: &'static str, links: &[&'static str]) -> Leaf {
    Leaf {
        path,
        text: words(&path.replace('/', "x")),
        links: links.to_vec(),
        menu: Vec::new(),
        hidden: Vec::new(),
    }
}

/// The address a link of the site leads to.
fn address(href: &str) -> String {
    if href.starts_with("http") {
        href.to_owned()
    } else {
        Api::url(href)
    }
}

impl Leaf {
    fn html(&self) -> String {
        let anchors = |links: &[&str], style: &str| {
            links
                .iter()
                .map(|href| format!("<p><a href=\"{href}\"{style}>to {href}</a></p>"))
                .collect::<Vec<_>>()
                .concat()
        };
        format!(
            "<!DOCTYPE html><html><head><title>{path}</title></head><body>\
             <nav>{menu}</nav><main><p>{text}</p>{links}{hidden}</main>\
             </body></html>",
            path = self.path,
            menu = anchors(&self.menu, ""),
            text = self.text,
            links = anchors(&self.links, ""),
            hidden = anchors(&self.hidden, " style=\"display:none\""),
        )
    }

    /// The links as a browser brings them back: the menu comes first in
    /// the document.
    fn seen(&self) -> Value {
        let link = |href: &&str, visible: bool, furniture: bool| {
            json!({
                "url": address(href), "text": format!("to {href}"), "rel": [],
                "visible": visible, "furniture": furniture,
            })
        };
        let mut links: Vec<Value> = self
            .menu
            .iter()
            .map(|href| link(href, true, true))
            .collect();
        links.extend(self.links.iter().map(|href| link(href, true, false)));
        links.extend(self.hidden.iter().map(|href| link(href, false, false)));
        json!(links)
    }
}

/// A small site: a home page, a chain four links deep, a page that says
/// what another says, one that nearly does, a page only the menu leads to,
/// a link nobody sees, a file and a link that leaves.
fn small_site() -> Vec<Leaf> {
    let mut home = leaf(
        "/",
        &[
            "/a",
            // The home page names it with a campaign tag; the page it is
            // clicked on names it without.
            "/b?utm_campaign=x",
            "/files/report.pdf",
            "http://elsewhere.test/x",
            "/a#top",
        ],
    );
    home.menu = vec!["/about"];
    home.hidden = vec!["/trap"];
    let page_a = leaf("/a", &["/a/1", "/b"]);
    let page_b = leaf("/b", &["/dup", "/near"]);
    // The same page under another address: what it says and what it
    // links to in its text are the same; only its menu has one link more.
    let mut dup = leaf("/dup", &["/a/1", "/b"]);
    dup.text.clone_from(&page_a.text);
    dup.menu = vec!["/only-from-dup"];
    // The same page with one word of 400 changed.
    let mut near = leaf("/near", &["/dup", "/near"]);
    near.text = page_b.text.replacen("xb75 ", "changed ", 1);
    near.menu = vec!["/c"];
    vec![
        home,
        page_a,
        leaf("/a/1", &["/a/2"]),
        leaf("/a/2", &["/a/3"]),
        leaf("/a/3", &["/a/4"]),
        leaf("/a/4", &[]),
        page_b,
        dup,
        near,
        leaf("/c", &[]),
        leaf("/about", &[]),
        leaf("/trap", &[]),
        leaf("/only-from-dup", &[]),
    ]
}

/// Serves a site to the http path.
async fn serve(api: &Api, site: &[Leaf], delay: Duration) {
    for page in site {
        Mock::given(method("GET"))
            .and(path(page.path))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_raw(page.html(), "text/html; charset=utf-8")
                    .set_delay(delay),
            )
            .mount(&api.lab.site)
            .await;
    }
}

/// Serves a site to the browsers of the lab.
fn show(api: &Api, site: &[Leaf]) {
    api.lab.chromium.with(|sidecar| {
        for page in site {
            sidecar.pages.insert(
                Api::url(page.path),
                json!({ "title": page.path, "dom_html": page.html(), "links": page.seen() }),
            );
        }
    });
}

/// The paths the site was asked for, in order.
async fn asked(api: &Api) -> Vec<String> {
    api.lab
        .site
        .received_requests()
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|request| request.url.path().to_owned())
        .collect()
}

fn ended(job: &Value) -> bool {
    matches!(
        job["state"].as_str(),
        Some("succeeded" | "partial" | "failed" | "cancelled")
    )
}

/// The path of an item's page.
fn path_of(item: &Value) -> String {
    item["url"]
        .as_str()
        .unwrap_or_default()
        .trim_start_matches(&Api::url(""))
        .to_owned()
}

/// A member of each item's `crawl` block, by the path of its page.
fn by_path(items: &[Value], member: &str) -> BTreeMap<String, Value> {
    items
        .iter()
        .map(|item| (path_of(item), item["crawl"][member].clone()))
        .collect()
}

/// The paths of the pages of a job's items, in the job's order.
fn paths(items: &[Value]) -> Vec<String> {
    items.iter().map(path_of).collect()
}

/// The personas that made the attempts of a request.
async fn personas_of(api: &Api, request: &str) -> Vec<String> {
    let request: RequestId = request.parse().unwrap();
    api.lab
        .store()
        .attempts()
        .list_for_request(request)
        .await
        .unwrap()
        .into_iter()
        .map(|attempt| attempt.persona_id.unwrap().to_string())
        .collect()
}

async fn count(api: &Api, table: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
        .fetch_one(api.lab.store().pool())
        .await
        .unwrap()
}

#[tokio::test]
async fn a_crawl_reads_a_site_along_its_links_as_far_as_it_may() {
    let mut api = Api::start_with(2, 149, FAST, quick).await;
    serve(&api, &small_site(), Duration::ZERO).await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let body = json!({
        "type": "crawl",
        "seeds": [Api::url("/")],
        "max_depth": 4,
        "defaults": { "level": 1, "include": ["headers"] },
    });

    let reply = api.post(&token, "/v1/jobs", &body).await;

    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let job = reply.json();
    let id = job["id"].as_str().unwrap().to_owned();
    assert_eq!(job["type"], "crawl");
    assert_eq!(job["state"], "queued");
    assert_eq!(job["visitors"], 1);
    // A crawl has no items yet: it grows by the pages it asks for.
    assert_eq!(job["items"]["total"], 0);
    assert_eq!(job["crawl"]["max_pages"], 100);
    assert_eq!(job["crawl"]["max_depth"], 4);
    assert_eq!(job["crawl"]["ended"], Value::Null);
    assert_eq!(job["crawl"]["sitemaps"], json!([]));

    let work = api.work();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");

    // The pages in the order a reader goes: the links of the open page,
    // those of the text first; a page read before when the open one has
    // none left; an address typed when the tab holds nothing more.
    let items = api.job_items(&token, &id).await;
    let read = paths(&items);
    assert_eq!(
        read,
        [
            "/", "/a", "/a/1", "/a/2", "/a/3", "/b", "/dup", "/near", "/c", "/about"
        ]
    );
    assert_eq!(asked(&api).await, read);
    for (item, seq) in items.iter().zip(0_u64..) {
        assert_eq!(item["seq"], seq, "{item}");
        assert_eq!(item["state"], "succeeded", "{item}");
        assert_eq!(item["outcome"], "ok", "{item}");
        assert_eq!(item["result"]["status"], 200, "{item}");
        assert_eq!(item["step"], Value::Null);
    }
    // The depth is the least number of links from the seed.
    let depths = by_path(&items, "depth");
    for (page, depth) in [
        ("/", 0),
        ("/a", 1),
        ("/b", 1),
        ("/about", 1),
        ("/a/1", 2),
        ("/dup", 2),
        ("/near", 2),
        ("/a/2", 3),
        ("/c", 3),
        ("/a/3", 4),
    ] {
        assert_eq!(depths[page], depth, "{page}");
    }
    let found_on = by_path(&items, "found_on");
    assert_eq!(found_on["/"], Value::Null);
    assert_eq!(found_on["/a"], Api::url("/"));
    assert_eq!(found_on["/a/2"], Api::url("/a/1"));
    assert_eq!(found_on["/about"], Api::url("/"));
    let found_by = by_path(&items, "found_by");
    assert_eq!(found_by["/"], "seed");
    assert_eq!(found_by["/c"], "link");
    // The http path has no tab: a page that a link led to names the page
    // that holds the link, and a page nothing in reach leads to names none.
    let reached = by_path(&items, "reached");
    assert_eq!(reached["/"], "typed");
    assert_eq!(reached["/a"], "referer");
    assert_eq!(reached["/b"], "referer");
    assert_eq!(reached["/about"], "typed");
    let sent = api.lab.site.received_requests().await.unwrap();
    let referer = |page: &str| {
        sent.iter()
            .find(|request| request.url.path() == page)
            .and_then(|request| request.headers.get("referer"))
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    };
    assert_eq!(referer("/"), None);
    assert_eq!(referer("/a/1"), Some(Api::url("/a")));
    // Back to the page that holds the link, not the one read last.
    assert_eq!(referer("/b"), Some(Api::url("/a")));
    assert_eq!(referer("/near"), Some(Api::url("/b")));
    assert_eq!(referer("/about"), None);

    // What says the same is flagged and its own links are not followed;
    // what nearly says the same is flagged and read on from.
    let duplicate_of = by_path(&items, "duplicate_of");
    assert_eq!(duplicate_of["/dup"], Api::url("/a"));
    assert_eq!(duplicate_of["/a"], Value::Null);
    assert!(!read.contains(&"/only-from-dup".to_owned()));
    let near = by_path(&items, "near_duplicate_of");
    assert_eq!(near["/near"]["url"], Api::url("/b"));
    assert!(near["/near"]["bits"].as_u64().unwrap() <= 6, "{near:?}");
    assert_eq!(near["/c"], Value::Null);
    let hashes = by_path(&items, "content_hash");
    assert_eq!(hashes["/dup"], hashes["/a"]);
    assert_ne!(hashes["/near"], hashes["/b"]);
    assert_eq!(hashes["/a"].as_str().unwrap().len(), 64);
    let links = by_path(&items, "links");
    // Of the home page: /a, /b and /about are followed (the second link
    // to /a is the same address); nobody sees /trap; the file and the
    // other site are known and not read.
    assert_eq!(links["/"], json!({ "found": 5, "new": 5 }));
    assert_eq!(links["/a"], json!({ "found": 2, "new": 1 }));
    assert_eq!(links["/dup"], Value::Null);

    let crawl = &done["crawl"];
    assert_eq!(crawl["discovered"], 14, "{crawl}");
    assert_eq!(crawl["fetched"], 10);
    assert_eq!(
        (&crawl["waiting"], &crawl["fetching"], &crawl["failed"]),
        (&json!(0), &json!(0), &json!(0))
    );
    assert_eq!(
        crawl["skipped"],
        json!({ "hidden": 1, "not_a_page": 1, "off_site": 1, "too_deep": 1 })
    );
    assert_eq!(crawl["duplicates"], 1);
    assert_eq!(crawl["near_duplicates"], 1);
    assert_eq!(crawl["depth_reached"], 4);
    assert_eq!(crawl["pages"], 10);
    assert_eq!(
        crawl["reached"],
        json!({ "typed": 2, "click": 0, "back_click": 0, "referer": 8 })
    );
    assert_eq!(crawl["ended"], "completed");
    assert_eq!(
        done["items"],
        json!({ "total": 10, "succeeded": 10, "failed": 0, "cancelled": 0, "pending": 0 })
    );
    // One visitor read the site, and nothing of who it was is shown.
    let mut visitors = BTreeSet::new();
    for item in &items {
        visitors.extend(personas_of(&api, item["request_id"].as_str().unwrap()).await);
    }
    assert_eq!(visitors.len(), 1, "{visitors:?}");
    assert_eq!(crawl.get("slots"), None);
    assert_eq!(count(&api, "crawl_frontier").await, 14);

    // A page the site has no more is asked for like any other and is no
    // page of the crawl: nothing is taken from what an error page says.
    Mock::given(method("GET"))
        .and(path("/gone"))
        .respond_with(ResponseTemplate::new(404).set_body_raw(
            leaf("/gone", &["/behind-the-error"]).html(),
            "text/html; charset=utf-8",
        ))
        .mount(&api.lab.site)
        .await;
    serve(&api, &[leaf("/start", &["/gone", "/c"])], Duration::ZERO).await;
    let reply = api
        .post(
            &token,
            "/v1/jobs",
            &json!({
                "type": "crawl", "seeds": [Api::url("/start")], "defaults": { "level": 1 },
            }),
        )
        .await;
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let done = api.job_until(&token, &id, ended).await;
    let items = api.job_items(&token, &id).await;
    assert_eq!(paths(&items), ["/start", "/gone", "/c"]);
    assert_eq!(items[1]["state"], "succeeded", "{}", items[1]);
    assert_eq!(items[1]["result"]["status"], 404);
    assert_eq!(items[1]["crawl"]["reached"], "referer");
    assert_eq!(items[1]["crawl"]["links"], Value::Null);
    assert_eq!(done["crawl"]["failed"], 1, "{done}");
    assert_eq!(done["crawl"]["fetched"], 2);
    assert_eq!(done["crawl"]["discovered"], 3);
    assert_eq!(done["state"], "succeeded");

    // A crawl that may go less deep leaves what is deeper: counted, and
    // never asked for.
    let before = asked(&api).await.len();
    let shallow = json!({
        "type": "crawl", "seeds": [Api::url("/")], "max_depth": 1, "max_pages": 3,
        "defaults": { "level": 1 },
    });
    let reply = api.post(&token, "/v1/jobs", &shallow).await;
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    let read = asked(&api).await[before..].to_vec();
    // No more pages than it may ask for: the fourth waits for ever.
    assert_eq!(read, ["/", "/a", "/b"]);
    let crawl = &done["crawl"];
    assert_eq!(crawl["ended"], "max_pages");
    assert_eq!(crawl["pages"], 3);
    assert_eq!(crawl["waiting"], 1);
    assert_eq!(crawl["skipped"]["too_deep"], 3, "{crawl}");
    work.stop().await;
    api.shut_down().await;
}

#[tokio::test]
async fn in_a_browser_a_crawl_clicks_its_way_and_never_follows_what_nobody_sees() {
    let mut api = Api::start_with(2, 149, BROWSER_FAST, quick).await;
    let site = small_site();
    show(&api, &site);
    // The home page is longer than the persona's patience with it.
    api.lab.chromium.with(|sidecar| {
        sidecar
            .scrolls
            .insert(Api::url("/"), (0.23, "patience".to_owned()));
    });
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let body = json!({
        "type": "crawl", "seeds": [Api::url("/")], "max_depth": 4, "defaults": { "level": 3 },
    });

    let reply = api.post(&token, "/v1/jobs", &body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");

    let items = api.job_items(&token, &id).await;
    assert_eq!(
        paths(&items),
        [
            "/", "/a", "/a/1", "/a/2", "/a/3", "/b", "/dup", "/near", "/c", "/about"
        ]
    );
    // How every page was reached, as the browser said it did it: the
    // seed typed, a link of the open page clicked, a link of a page read
    // before clicked after going back to it, and what the tab no longer
    // leads to typed.
    let reached = by_path(&items, "reached");
    let backs = by_path(&items, "backs");
    for (page, way, back) in [
        ("/", "typed", Value::Null),
        ("/a", "click", json!(0)),
        ("/a/1", "click", json!(0)),
        ("/a/3", "click", json!(0)),
        ("/b", "back_click", json!(3)),
        ("/dup", "click", json!(0)),
        ("/near", "back_click", json!(1)),
        ("/c", "click", json!(0)),
        ("/about", "typed", Value::Null),
    ] {
        assert_eq!(reached[page], way, "{page}");
        assert_eq!(backs[page], back, "{page}");
    }
    assert_eq!(
        done["crawl"]["reached"],
        json!({ "typed": 2, "click": 6, "back_click": 2, "referer": 0 })
    );
    assert_eq!(done["crawl"]["skipped"]["hidden"], 1);

    // What the sidecar was asked: the links of every page, a click from
    // the page the persona has been reading, and a patience of its own
    // for every page.
    let navigated = api.lab.chromium.with(|sidecar| sidecar.navigated.clone());
    assert_eq!(navigated.len(), 10);
    assert!(
        navigated
            .iter()
            .all(|asked| asked["capture"]["links"] == true)
    );
    assert_eq!(navigated[0]["behavior"].get("entry"), None);
    assert_eq!(
        navigated[1]["behavior"]["entry"],
        json!({ "from_url": Api::url("/"), "max_backs": 0 })
    );
    assert_eq!(navigated[5]["url"], Api::url("/b"));
    assert_eq!(
        navigated[5]["behavior"]["entry"]["from_url"],
        Api::url("/a")
    );
    // Where the link stands some entries back, exactly as many.
    let near = navigated
        .iter()
        .find(|asked| asked["url"] == Api::url("/near"))
        .unwrap();
    assert_eq!(near["behavior"]["entry"]["max_backs"], 1);
    let patiences: BTreeSet<u64> = navigated
        .iter()
        .map(|asked| asked["behavior"]["patience_ms"].as_u64().unwrap())
        .collect();
    assert_eq!(patiences.len(), 10, "{patiences:?}");
    assert!(
        patiences
            .iter()
            .all(|patience| (4_800..=300_000).contains(patience))
    );
    // One persona in one window read all of it.
    let contexts: BTreeSet<&str> = navigated
        .iter()
        .map(|asked| asked["context_id"].as_str().unwrap())
        .collect();
    assert_eq!(contexts.len(), 1);

    // A page that was longer than the persona's patience says how far it
    // came and what ended it; the patience is kept with the attempt.
    let scroll = by_path(&items, "scroll");
    assert_eq!(scroll["/"]["ended_by"], "patience");
    assert_eq!(scroll["/"]["reached"], 0.23);
    assert_eq!(
        scroll["/"]["patience_ms"],
        navigated[0]["behavior"]["patience_ms"]
    );
    assert_eq!(scroll["/a"]["ended_by"], "depth");
    let request: RequestId = items[0]["request_id"].as_str().unwrap().parse().unwrap();
    let attempts = api
        .lab
        .store()
        .attempts()
        .list_for_request(request)
        .await
        .unwrap();
    assert_eq!(
        attempts[0].patience_ms,
        navigated[0]["behavior"]["patience_ms"].as_u64()
    );
    work.stop().await;
    api.shut_down().await;
}

/// The host's own connection, with names of the operator's network that no
/// public site has.
fn own_network(config: &mut Config) {
    quick(config);
    config.egress.mode = kage_core::config::EgressMode::Direct;
    config.egress.direct.private_names = vec!["nas.home.arpa".to_owned(), "printer".to_owned()];
    config.security.resolve_on_host = true;
    config.webhooks.allowed_origins = vec!["http://nas.home.arpa".to_owned()];
}

/// F613: under `egress.mode: direct` a listed name is read wherever it
/// comes up: asked for, as a redirect's target, as a crawl's seed and in
/// its sitemap; a name beside it is refused in each of these places.
#[tokio::test]
async fn a_listed_name_of_the_operators_network_is_read_and_none_near_it() {
    let mut api = Api::start_with(0, 149, FAST, own_network).await;
    // All of them are this machine: only the list tells them apart.
    *api.lab.names.here.lock().unwrap() = [
        "nas.home.arpa",
        "printer",
        "tv.home.arpa",
        "disk.nas.home.arpa",
        "scanner",
    ]
    .map(str::to_owned)
    .to_vec();
    let port = api.lab.site.address().port();
    let at = |host: &str, path: &str| format!("http://{host}:{port}{path}");
    serve(&api, &[leaf("/", &[]), leaf("/named", &[])], Duration::ZERO).await;
    for (from, to) in [
        ("/to-printer", at("printer", "/named")),
        ("/to-tv", at("tv.home.arpa", "/named")),
        ("/to-disk", at("disk.nas.home.arpa", "/named")),
        ("/to-scanner", at("scanner", "/named")),
    ] {
        Mock::given(method("GET"))
            .and(path(from))
            .respond_with(ResponseTemplate::new(302).insert_header("location", to))
            .mount(&api.lab.site)
            .await;
    }
    let map = format!(
        "<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\
         <url><loc>{}</loc></url></urlset>",
        at("nas.home.arpa", "/named")
    );
    Mock::given(method("GET"))
        .and(path("/sitemap.xml"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(map, "application/xml"))
        .mount(&api.lab.site)
        .await;
    let token = api.key(&[Scope::Fetch, Scope::Jobs, Scope::Crawl]).await;
    let fetch = async |url: String| {
        let body = json!({ "url": url, "level": 0 });
        api.post(&token, "/v1/fetch", &body).await
    };

    for (host, path, last) in [
        ("nas.home.arpa", "/named", at("nas.home.arpa", "/named")),
        ("NAS.Home.Arpa.", "/named", at("nas.home.arpa", "/named")),
        ("nas.home.arpa", "/to-printer", at("printer", "/named")),
    ] {
        let reply = fetch(at(host, path)).await;
        assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.json());
        let result = reply.json();
        assert_eq!(result["outcome"], "ok", "{result}");
        assert_eq!(result["final_url"], json!(last), "{result}");
    }
    let before = asked(&api).await.len();
    for near in ["tv.home.arpa", "disk.nas.home.arpa", "scanner", "localhost"] {
        fetch(at(near, "/named"))
            .await
            .problem(StatusCode::UNPROCESSABLE_ENTITY, "ssrf_denied");
    }
    assert_eq!(asked(&api).await.len(), before);
    for hop in ["/to-tv", "/to-disk", "/to-scanner"] {
        let result = fetch(at("nas.home.arpa", hop)).await.json();
        assert_eq!(result["outcome"], "ssrf_denied", "{hop}: {result}");
    }
    // Of the refused hops only the address that sent there was asked for.
    assert_eq!(asked(&api).await.len(), before + 3);

    let crawl = |seed: String| {
        json!({
            "type": "crawl", "seeds": [seed], "use_sitemaps": true,
            "defaults": { "level": 0 },
        })
    };
    api.post(&token, "/v1/jobs", &crawl(at("tv.home.arpa", "/")))
        .await
        .problem(StatusCode::UNPROCESSABLE_ENTITY, "ssrf_denied");
    // A webhook's receiver has a list of its own.
    let mut told = crawl(at("nas.home.arpa", "/"));
    told["webhook"] = json!({
        "url": "http://nas.home.arpa/hook", "secret": "a-secret-of-sixteen-bytes",
    });
    api.post(&token, "/v1/jobs", &told)
        .await
        .problem(StatusCode::UNPROCESSABLE_ENTITY, "ssrf_denied");
    let reply = api
        .post(&token, "/v1/jobs", &crawl(at("nas.home.arpa", "/")))
        .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();
    let done = api.job_until(&token, &id, ended).await;
    let mut seen = asked(&api).await.split_off(before + 3);
    seen.sort();
    assert_eq!(seen, ["/", "/named", "/sitemap.xml"], "{done}");
    work.stop().await;
    api.shut_down().await;
}

/// F613: under `egress.mode: proxies` the list opens nothing.
#[tokio::test]
async fn under_the_pool_a_listed_name_is_refused_like_any_other() {
    let mut api = Api::start_with(1, 149, FAST, |config| {
        own_network(config);
        config.egress.mode = kage_core::config::EgressMode::Proxies;
        // No address to judge: the name alone is refused.
        config.security.resolve_on_host = false;
    })
    .await;
    *api.lab.names.here.lock().unwrap() = vec!["nas.home.arpa".to_owned()];
    let token = api.key(&[Scope::Fetch]).await;
    for level in 0..=3 {
        let body = json!({ "url": "http://nas.home.arpa/", "level": level });
        api.post(&token, "/v1/fetch", &body)
            .await
            .problem(StatusCode::UNPROCESSABLE_ENTITY, "ssrf_denied");
    }
    assert_eq!(asked(&api).await, Vec::<String>::new());
    api.shut_down().await;
}

/// A gzipped sitemap that names `/packed/only` of the lab's site, as
/// base64: what Firefox hands over of a file it saved.
const PACKED: &str = "H4sIAAAAAAACCjWOTQ6CMBSEr0K6NfQ9MBokpew8AR6gKQ0Q+xdeFby9AXEzi8n3TUa0q7PZ28w0Bd+wgiPLjNehn/zQsEd3zyvWSvGaLZmUrc56atiYUqwBlmXhNCXjVCQe5gFIj8YpgqME5De2u1LYoOWh0Rgif6rB8GQoQVT6aXoI3n4EbJiwipILvSyxvOYF5njpsKrPWCOecEsBf0TAvg6/f/ILsWnS0s4AAAA=";

/// A sitemap as a browser brings it back: the file as the server sent it.
fn raw(body: &str) -> Value {
    json!({
        "raw_body": { "data": body, "encoding": "utf8", "bytes": body.len(), "truncated": false },
        "dom_html": "<html><body><pre>a sitemap</pre></body></html>",
        "title": "",
    })
}

#[tokio::test]
async fn sitemaps_are_read_by_a_scout_and_never_by_the_sites_reader() {
    let mut api = Api::start_with(3, 149, BROWSER_FAST, quick).await;
    let site = vec![
        leaf("/", &["/a"]),
        leaf("/a", &[]),
        leaf("/only", &[]),
        leaf("/deep/only", &[]),
        leaf("/packed/only", &[]),
    ];
    show(&api, &site);
    api.lab.chromium.with(|sidecar| {
        sidecar.pages.insert(
            Api::url("/sitemap.xml"),
            raw(&format!(
                "<?xml version=\"1.0\"?><sitemapindex xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\
                 <sitemap><loc>{}</loc></sitemap><sitemap><loc>{}</loc></sitemap>\
                 <sitemap><loc>{}</loc></sitemap>\
                 <sitemap><loc>http://elsewhere.test/sitemap.xml</loc></sitemap></sitemapindex>",
                Api::url("/sitemaps/pages.xml"),
                Api::url("/sitemaps/more.xml.gz"),
                Api::url("/sitemaps/kept.xml.gz"),
            )),
        );
        // A browser saves a gzipped file and says the navigation was
        // aborted. Of one the bytes did not come; those of the other did, and
        // they are a sitemap.
        let saved = json!({ "code": "aborted", "message": "the answer is a file", "net_error": null });
        let file = json!({ "file_name": null });
        sidecar.pages.insert(
            Api::url("/sitemaps/more.xml.gz"),
            json!({ "error": saved, "download": file, "raw_body": null, "dom_html": null }),
        );
        sidecar.pages.insert(
            Api::url("/sitemaps/kept.xml.gz"),
            json!({
                "error": saved,
                "download": file,
                "dom_html": null,
                "raw_body": { "data": PACKED, "encoding": "base64", "bytes": 176, "truncated": false },
            }),
        );
        sidecar.pages.insert(
            Api::url("/sitemaps/pages.xml"),
            raw(&format!(
                "<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\
                 <url><loc>{}</loc><lastmod>2026-09-30</lastmod></url>\
                 <url><loc>{}</loc></url><url><loc>{}</loc></url>\
                 <url><loc>http://elsewhere.test/x</loc></url></urlset>",
                Api::url("/only"),
                Api::url("/deep/only"),
                Api::url("/a"),
            )),
        );
    });
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let body = json!({
        "type": "crawl", "seeds": [Api::url("/")], "use_sitemaps": true, "max_depth": 1,
        "defaults": { "level": 3 },
    });

    let reply = api.post(&token, "/v1/jobs", &body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");

    // The sitemaps were read first, the index and what it names of the
    // same site; the pages only a sitemap names are places to start from.
    let navigated = api.lab.chromium.with(|sidecar| sidecar.navigated.clone());
    let order: Vec<&str> = navigated
        .iter()
        .map(|asked| {
            asked["url"]
                .as_str()
                .unwrap()
                .trim_start_matches(&Api::url(""))
        })
        .collect();
    // Each file was asked for once: a file that was saved and not shown
    // is not asked for again from another address.
    assert_eq!(
        order[..4],
        [
            "/sitemap.xml",
            "/sitemaps/pages.xml",
            "/sitemaps/more.xml.gz",
            "/sitemaps/kept.xml.gz"
        ]
    );
    let mut pages: Vec<&str> = order[4..].to_vec();
    pages.sort_unstable();
    assert_eq!(pages, ["/", "/a", "/deep/only", "/only", "/packed/only"]);
    assert_eq!(
        done["crawl"]["sitemaps"],
        json!([
            { "site": "kage.test", "url": Api::url("/sitemap.xml"), "state": "index", "urls": 3 },
            { "site": "kage.test", "url": Api::url("/sitemaps/pages.xml"), "state": "read", "urls": 4 },
            { "site": "kage.test", "url": Api::url("/sitemaps/more.xml.gz"), "state": "sitemap_unreadable", "urls": 0 },
            { "site": "kage.test", "url": Api::url("/sitemaps/kept.xml.gz"), "state": "read", "urls": 1 },
        ])
    );
    let items = api.job_items(&token, &id).await;
    let found_by = by_path(&items, "found_by");
    assert_eq!(found_by["/only"], "sitemap");
    assert_eq!(found_by["/deep/only"], "sitemap");
    assert_eq!(found_by["/"], "seed");
    // The sitemap named it before the home page was read.
    assert_eq!(found_by["/a"], "sitemap");
    let depths = by_path(&items, "depth");
    assert_eq!(
        (&depths["/only"], &depths["/deep/only"]),
        (&json!(0), &json!(0))
    );
    assert_eq!(by_path(&items, "lastmod")["/only"], "2026-09-30T00:00:00Z");
    assert_eq!(found_by["/packed/only"], "sitemap");
    assert_eq!(
        by_path(&items, "lastmod")["/packed/only"],
        "2026-10-05T08:30:00Z"
    );
    assert_eq!(done["crawl"]["skipped"]["off_site"], 1);
    assert_eq!(done["items"]["total"], 5);

    // The scout asked for the sitemaps, typed and in its own window; the
    // reader asked for the pages, and neither ever did the other's part.
    let window = |asked: &Value| asked["context_id"].as_str().unwrap().to_owned();
    let scouts: BTreeSet<String> = navigated[..4].iter().map(window).collect();
    let readers: BTreeSet<String> = navigated[4..].iter().map(window).collect();
    assert!(scouts.is_disjoint(&readers), "{scouts:?} {readers:?}");
    assert_eq!(readers.len(), 1);
    // One scout a site: a file the browser saved and showed nothing of
    // did not make another address ask for the next one.
    assert_eq!(scouts.len(), 1, "{scouts:?}");
    assert_eq!(count(&api, "site_scouts").await, 1);
    for asked in &navigated[..4] {
        assert_eq!(asked["behavior"].get("entry"), None);
        assert_eq!(asked["capture"]["raw"], true);
    }

    // Where nobody but the reader could ask, nobody asks: a reader does
    // not open /sitemap.xml.
    work.stop().await;
    api.shut_down().await;
    let mut api = Api::start_with(1, 149, BROWSER_FAST, quick).await;
    show(&api, &site);
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let reply = api.post(&token, "/v1/jobs", &body).await;
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(
        done["crawl"]["sitemaps"],
        json!([{ "site": "kage.test", "url": Api::url("/sitemap.xml"), "state": "no_scout", "urls": 0 }])
    );
    let navigated = api.lab.chromium.with(|sidecar| sidecar.navigated.clone());
    assert!(
        navigated
            .iter()
            .all(|asked| !asked["url"].as_str().unwrap().contains("sitemap")),
        "{navigated:?}"
    );
    assert_eq!(done["items"]["total"], 2);
    work.stop().await;
    api.shut_down().await;
}

/// What `deny` names is not asked for as a sitemap either: not at
/// `/sitemap.xml`, not where an index names it (neither takes the place of a
/// file that may be read), and not by way of a redirect,
/// which a plain client does not follow and a browser's file is dropped after.
#[tokio::test]
async fn no_sitemap_that_deny_names_is_read() {
    for level in [0, 3] {
        let mut api = Api::start_with(3, 149, BROWSER_FAST, |config| {
            quick(config);
            config.crawl.max_sitemaps = 3;
        })
        .await;
        let site = [leaf("/", &[]), leaf("/open", &[]), leaf("/shut", &[])];
        serve(&api, &site, Duration::ZERO).await;
        show(&api, &site);
        let urlset = |path: &str| {
            format!(
                "<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\
                 <url><loc>{}</loc></url></urlset>",
                Api::url(path)
            )
        };
        let index = format!(
            "<sitemapindex xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\
             <sitemap><loc>{}</loc></sitemap><sitemap><loc>{}</loc></sitemap></sitemapindex>",
            Api::url("/closed/map.xml"),
            Api::url("/maps/open.xml"),
        );
        for (at, body) in [
            ("/maps/index.xml", index),
            ("/maps/open.xml", urlset("/open")),
            ("/closed/map.xml", urlset("/shut")),
            ("/sitemap.xml", urlset("/shut")),
        ] {
            Mock::given(method("GET"))
                .and(path(at))
                .respond_with(
                    ResponseTemplate::new(200).set_body_raw(body.clone(), "application/xml"),
                )
                .mount(&api.lab.site)
                .await;
            api.lab.chromium.with(|sidecar| {
                sidecar.pages.insert(Api::url(at), raw(&body));
            });
        }
        let closed = Api::url("/closed/map.xml");
        Mock::given(method("GET"))
            .and(path("/maps/moved.xml"))
            .respond_with(ResponseTemplate::new(302).insert_header("location", closed.as_str()))
            .mount(&api.lab.site)
            .await;
        api.lab.chromium.with(|sidecar| {
            let mut moved = raw(&urlset("/shut"));
            moved["final_url"] = json!(closed);
            moved["redirects"] = json!([{
                "url": Api::url("/maps/moved.xml"), "status": 302, "location": closed,
            }]);
            sidecar.pages.insert(Api::url("/maps/moved.xml"), moved);
        });
        let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
        let body = json!({
            "type": "crawl", "seeds": [Api::url("/")], "use_sitemaps": true,
            "sitemaps": [Api::url("/maps/index.xml"), Api::url("/maps/moved.xml")],
            "deny": ["/closed/", "/sitemap\\.xml$"], "defaults": { "level": level },
        });
        let reply = api.post(&token, "/v1/jobs", &body).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
        let id = reply.json()["id"].as_str().unwrap().to_owned();
        let work = api.work();
        let done = api.job_until(&token, &id, ended).await;
        assert_eq!(done["state"], "succeeded", "{done}");
        let files: Vec<(String, &Value)> = done["crawl"]["sitemaps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|one| {
                let url = one["url"].as_str().unwrap();
                (
                    url.trim_start_matches(&Api::url("")).to_owned(),
                    &one["state"],
                )
            })
            .collect();
        assert_eq!(
            files,
            [
                ("/maps/index.xml".to_owned(), &json!("index")),
                ("/maps/moved.xml".to_owned(), &json!("failed")),
                ("/maps/open.xml".to_owned(), &json!("read")),
            ],
            "level {level}: {done}"
        );
        let items = api.job_items(&token, &id).await;
        let read: BTreeSet<String> = paths(&items).into_iter().collect();
        assert_eq!(read, BTreeSet::from(["/", "/open"].map(str::to_owned)));
        let asked: Vec<String> = if level == 0 {
            let asked = asked_with(&api).await;
            asked.into_iter().map(|(at, ..)| at).collect()
        } else {
            let asked = api.lab.chromium.with(|sidecar| sidecar.navigated.clone());
            let address = |one: &Value| one["url"].as_str().unwrap().to_owned();
            asked.iter().map(address).collect()
        };
        assert!(
            !asked
                .iter()
                .any(|at| at.contains("/closed/") || at.ends_with("/sitemap.xml")),
            "level {level}: {asked:?}"
        );
        work.stop().await;
        api.shut_down().await;
    }
}

/// F661: one file named with and without a fragment is one request and takes
/// one of the site's places. Where the files a crawl names take them all,
/// `/sitemap.xml` is not asked for, and is listed as what was not read.
#[tokio::test]
async fn each_sitemap_is_asked_for_once_and_one_without_a_place_is_listed() {
    let mut api = Api::start_with(3, 149, BROWSER_FAST, |config| {
        quick(config);
        config.crawl.max_sitemaps = 2;
    })
    .await;
    serve(&api, &[leaf("/", &[])], Duration::ZERO).await;
    let urlset = format!(
        "<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\
         <url><loc>{}</loc></url></urlset>",
        Api::url("/")
    );
    let files = ["/maps/a.xml", "/maps/b.xml", "/sitemap.xml"];
    for at in files {
        Mock::given(method("GET"))
            .and(path(at))
            .respond_with(
                ResponseTemplate::new(200).set_body_raw(urlset.clone(), "application/xml"),
            )
            .mount(&api.lab.site)
            .await;
    }
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let work = api.work();
    for (named, listed, asked) in [
        (
            ["/maps/a.xml#one", "/maps/a.xml"],
            vec![("/maps/a.xml", "read"), ("/sitemap.xml", "read")],
            [1, 0, 1],
        ),
        (
            ["/maps/a.xml", "/maps/b.xml"],
            vec![
                ("/maps/a.xml", "read"),
                ("/maps/b.xml", "read"),
                ("/sitemap.xml", "not_read"),
            ],
            [2, 1, 1],
        ),
    ] {
        let body = json!({
            "type": "crawl", "seeds": [Api::url("/")], "use_sitemaps": true,
            "sitemaps": named.map(Api::url), "defaults": { "level": 0 },
        });
        let reply = api.post(&token, "/v1/jobs", &body).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
        let id = reply.json()["id"].as_str().unwrap().to_owned();
        let done = api.job_until(&token, &id, ended).await;
        assert_eq!(done["state"], "succeeded", "{done}");
        let seen: Vec<(String, &str)> = done["crawl"]["sitemaps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|one| {
                (
                    one["url"].as_str().unwrap().to_owned(),
                    one["state"].as_str().unwrap(),
                )
            })
            .collect();
        let listed: Vec<(String, &str)> = listed
            .into_iter()
            .map(|(at, state)| (Api::url(at), state))
            .collect();
        assert_eq!(seen, listed, "{done}");
        let requests = api.lab.site.received_requests().await.unwrap();
        let times = files.map(|at| {
            requests
                .iter()
                .filter(|request| request.url.path() == at)
                .count()
        });
        assert_eq!(times, asked, "{files:?}");
    }
    work.stop().await;
    api.shut_down().await;
}

/// F490: a sitemap's name is looked up just before it is asked for, as a
/// page's is: one whose name changed since the crawl was accepted, and one
/// that an index names, are not asked for where the guard refuses them.
#[tokio::test]
async fn a_sitemaps_name_is_checked_like_a_pages() {
    let mut api = Api::start_with(3, 149, BROWSER_FAST, |config| {
        quick(config);
        config.security.resolve_on_host = true;
    })
    .await;
    show(&api, &[leaf("/", &[]), leaf("/open", &[])]);
    let hidden = format!("http://{HIDDEN}/map.xml");
    let named = "http://maps.kage.test/map.xml";
    let kept = "http://plans.kage.test/map.xml";
    api.lab.chromium.with(|sidecar| {
        let index = format!(
            "<sitemapindex xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\
             <sitemap><loc>{hidden}</loc></sitemap></sitemapindex>"
        );
        let map = format!(
            "<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\
             <url><loc>{}</loc></url></urlset>",
            Api::url("/open")
        );
        let pages = &mut sidecar.pages;
        pages.insert(Api::url("/index.xml"), raw(&index));
        for file in [named, kept, hidden.as_str()] {
            pages.insert(file.to_owned(), raw(&map));
        }
    });
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let body = json!({
        "type": "crawl", "seeds": [Api::url("/")],
        "sitemaps": [Api::url("/index.xml"), named, kept], "defaults": { "level": 3 },
    });
    let reply = api.post(&token, "/v1/jobs", &body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let moved = "maps.kage.test".to_owned();
    api.lab.names.moved.lock().unwrap().push(moved);
    let work = api.work();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    let states: Vec<(&Value, &Value)> = done["crawl"]["sitemaps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|one| (&one["url"], &one["state"]))
        .collect();
    assert_eq!(
        states,
        [
            (&json!(Api::url("/index.xml")), &json!("index")),
            (&json!(named), &json!("failed")),
            (&json!(kept), &json!("read")),
            (&json!(hidden), &json!("failed")),
        ],
        "{done}"
    );
    let asked = api.lab.chromium.with(|sidecar| sidecar.navigated.clone());
    for refused in [named, hidden.as_str()] {
        assert!(asked.iter().all(|one| one["url"] != refused), "{asked:?}");
    }
    work.stop().await;
    api.shut_down().await;
}

#[tokio::test]
async fn a_crawl_is_accepted_whole_or_not_at_all_and_needs_its_scope() {
    let mut api = Api::start_with(1, 149, FAST, quick).await;
    let jobs_only = api.key(&[Scope::Jobs]).await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let level = json!({ "level": 1 });
    let body = json!({ "type": "crawl", "seeds": [Api::url("/")], "defaults": level });

    // A crawl asks a site for pages nobody named: a scope of its own.
    api.post(&jobs_only, "/v1/jobs", &body)
        .await
        .problem(StatusCode::FORBIDDEN, "scope_missing");
    for (refused, code, field) in [
        // Every page of a crawl is fetched at the level of its defaults,
        // and a crawl names it.
        (
            json!({ "type": "crawl", "seeds": [Api::url("/")] }),
            "level_required",
            "defaults.level",
        ),
        (
            json!({ "type": "crawl", "seeds": [Api::url("/")], "defaults": { "include": ["headers"] } }),
            "level_required",
            "defaults.level",
        ),
        // A null is no level (F714).
        (
            json!({ "type": "crawl", "seeds": [Api::url("/")], "defaults": { "level": null } }),
            "validation_failed",
            "defaults.level",
        ),
        // Visitors are personas, and a plain client has none.
        (
            json!({ "type": "crawl", "seeds": [Api::url("/")], "visitors": 1, "defaults": { "level": 0 } }),
            "validation_failed",
            "visitors",
        ),
        (
            json!({ "type": "crawl", "seeds": [], "defaults": level }),
            "validation_failed",
            "seeds",
        ),
        (
            json!({ "type": "crawl", "seeds": [Api::url("/")], "max_depth": 99, "defaults": level }),
            "validation_failed",
            "max_depth",
        ),
        (
            json!({ "type": "crawl", "seeds": [Api::url("/")], "allow": ["("], "defaults": level }),
            "validation_failed",
            "allow",
        ),
        (
            json!({ "type": "crawl", "seeds": [Api::url("/")], "visitors": 11, "defaults": level }),
            "validation_failed",
            "visitors",
        ),
        (
            json!({ "type": "crawl", "seeds": [Api::url("/"), Api::url("/login")], "deny": ["/login"], "defaults": level }),
            "validation_failed",
            "seeds",
        ),
    ] {
        let problem = api
            .post(&token, "/v1/jobs", &refused)
            .await
            .problem(StatusCode::UNPROCESSABLE_ENTITY, code);
        assert_eq!(problem["field"], field, "{problem}");
    }
    // A job keeps its pages' requests until they run, and Kage holds no
    // caller's credential: a crawl takes none.
    for (level, name) in [
        (0, "Cookie"),
        (0, "authorization"),
        (1, "Cookie"),
        (1, "authorization"),
    ] {
        let problem = api
            .post(
                &token,
                "/v1/jobs",
                &json!({
                    "type": "crawl", "seeds": [Api::url("/")],
                    "defaults": { "level": level, "headers": { name: "sid=1" } },
                }),
            )
            .await
            .problem(StatusCode::UNPROCESSABLE_ENTITY, "header_denied");
        assert_eq!(problem["header"], name, "{problem}");
    }
    // What a seed's page could not be fetched with is refused as a fetch
    // would be, and names the seed.
    let below = api
        .post(
            &token,
            "/v1/jobs",
            &json!({ "type": "crawl", "seeds": [Api::url("/")], "defaults": { "level": 2, "behavior": { "dwell_ms": 3000 } } }),
        )
        .await
        .problem(StatusCode::UNPROCESSABLE_ENTITY, "validation_failed");
    assert_eq!(below["field"], "behavior", "{below}");
    assert_eq!(below["item"], 0, "{below}");
    let denied = api
        .post(
            &token,
            "/v1/jobs",
            &json!({ "type": "crawl", "seeds": [Api::url("/"), "http://169.254.169.254/latest"], "defaults": level }),
        )
        .await
        .problem(StatusCode::UNPROCESSABLE_ENTITY, "ssrf_denied");
    assert_eq!(denied["item"], 1);
    // A host with an empty label names no host (ssrf-04, F104).
    let denied = api
        .post(
            &token,
            "/v1/jobs",
            &json!({ "type": "crawl", "seeds": [Api::url("/"), "http://127.0.0.1../"], "defaults": level }),
        )
        .await
        .problem(StatusCode::UNPROCESSABLE_ENTITY, "ssrf_denied");
    assert_eq!(denied["item"], 1);
    api.post(
        &token,
        "/v1/jobs",
        &json!({ "type": "crawl", "seeds": [Api::url("/")], "personas": 2, "defaults": level }),
    )
    .await
    .problem(StatusCode::UNPROCESSABLE_ENTITY, "validation_failed");
    assert_eq!(count(&api, "jobs").await, 0);
    assert_eq!(count(&api, "crawl_frontier").await, 0);

    // The same crawl under the same key is the same job.
    let keyed = |body: &Value| {
        let mut request = request(Method::POST, "/v1/jobs", Some(&token), Some(body));
        request
            .headers_mut()
            .insert("idempotency-key", "crawl-1".parse().unwrap());
        request
    };
    let first = api.send(keyed(&body)).await;
    assert_eq!(first.status, StatusCode::CREATED, "{:?}", first.json());
    let again = api.send(keyed(&body)).await;
    assert_eq!(again.status, StatusCode::OK);
    assert_eq!(again.header("idempotency-replayed"), Some("true"));
    assert_eq!(again.json()["id"], first.json()["id"]);
    api.send(keyed(
        &json!({ "type": "crawl", "seeds": [Api::url("/other")], "defaults": level }),
    ))
    .await
    .problem(StatusCode::CONFLICT, "idempotency_key_reused");
    assert_eq!(count(&api, "jobs").await, 1);
    api.shut_down().await;
}

#[tokio::test]
async fn a_cancel_stops_a_crawl_within_one_page_and_a_crawl_goes_on_after_a_restart() {
    let mut api = Api::start_with(2, 149, FAST, quick).await;
    // A chain of pages that each take a while.
    let chain: Vec<Leaf> = vec![
        leaf("/", &["/s/1"]),
        leaf("/s/1", &["/s/2"]),
        leaf("/s/2", &["/s/3"]),
        leaf("/s/3", &["/s/4"]),
        leaf("/s/4", &["/s/5"]),
        leaf("/s/5", &["/s/6"]),
        leaf("/s/6", &["/s/7"]),
        leaf("/s/7", &["/s/8"]),
        leaf("/s/8", &[]),
    ];
    serve(&api, &chain, Duration::from_millis(400)).await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let body = json!({
        "type": "crawl", "seeds": [Api::url("/")], "max_depth": 20,
        "defaults": { "level": 1 },
    });
    let cancel = |id: &str| format!("/v1/jobs/{id}/cancel");

    // Before anybody worked it: nothing is ever asked of the site.
    let reply = api.post(&token, "/v1/jobs", &body).await;
    let early = reply.json()["id"].as_str().unwrap().to_owned();
    let cancelled = api
        .call(Method::POST, &cancel(&early), Some(&token), None)
        .await;
    assert_eq!(cancelled.json()["cancel_requested"], true);
    let work = api.work();
    let done = api.job_until(&token, &early, ended).await;
    assert_eq!(done["state"], "cancelled", "{done}");
    assert_eq!(done["crawl"]["ended"], "cancelled");
    assert_eq!(done["items"]["total"], 0);
    assert_eq!(asked(&api).await.len(), 0);

    // While it reads: the page that is being read is finished, and not
    // one more is asked for.
    let reply = api.post(&token, "/v1/jobs", &body).await;
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    api.job_until(&token, &id, |job| {
        job["items"]["succeeded"].as_u64() >= Some(2)
    })
    .await;
    let at_cancel = api
        .call(Method::POST, &cancel(&id), Some(&token), None)
        .await
        .json();
    let before = at_cancel["items"]["succeeded"].as_u64().unwrap();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "cancelled", "{done}");
    let succeeded = done["items"]["succeeded"].as_u64().unwrap();
    assert!(
        succeeded <= before + 1,
        "{succeeded} pages ended, {before} had when the cancel came"
    );
    assert_eq!(done["items"]["pending"], 0);
    assert_eq!(done["crawl"]["ended"], "cancelled");
    assert_eq!(done["crawl"]["fetched"], succeeded);
    assert_eq!(done["crawl"]["fetching"], 0);
    assert!(done["crawl"]["waiting"].as_u64() >= Some(1), "{done}");
    // The site saw the pages that ended and none after them.
    assert_eq!(asked(&api).await.len() as u64, succeeded);
    work.stop().await;

    // A crawl whose worker stops goes on where it stands: no page is
    // asked for twice, none is left out.
    let before = asked(&api).await.len();
    let reply = api.post(&token, "/v1/jobs", &body).await;
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();
    api.job_until(&token, &id, |job| {
        job["items"]["succeeded"].as_u64() >= Some(3)
    })
    .await;
    work.stop().await;
    let stopped = api.get(&token, &format!("/v1/jobs/{id}")).await.json();
    assert!(!ended(&stopped), "{stopped}");
    let work = api.work();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(done["crawl"]["ended"], "completed");
    assert_eq!(done["items"]["total"], 9);
    let seen = asked(&api).await[before..].to_vec();
    assert_eq!(
        seen,
        [
            "/", "/s/1", "/s/2", "/s/3", "/s/4", "/s/5", "/s/6", "/s/7", "/s/8"
        ]
    );
    let items = api.job_items(&token, &id).await;
    assert_eq!(items.len(), 9);
    assert!(items.iter().all(|item| item["state"] == "succeeded"));
    work.stop().await;
    api.shut_down().await;
}

#[tokio::test]
async fn a_page_whose_result_was_stored_when_the_crawl_changed_hands_keeps_its_links() {
    let mut api = Api::start_with(2, 149, FAST, quick).await;
    // A home page that takes a while and leads to two pages; one of its
    // links nobody can see.
    let mut home = leaf("/", &["/s/1", "/s/2"]);
    home.hidden = vec!["/trap"];
    let rest = [leaf("/s/1", &[]), leaf("/s/2", &[]), leaf("/trap", &[])];
    serve(&api, &[home], Duration::from_millis(2500)).await;
    serve(&api, &rest, Duration::from_millis(50)).await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let body = json!({
        "type": "crawl", "seeds": [Api::url("/")], "defaults": { "level": 1 },
    });
    let reply = api.post(&token, "/v1/jobs", &body).await;
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let job: JobId = id.parse().unwrap();
    let pool = api.lab.store().pool().clone();
    let work = api.work();

    // The home page is being read.
    for _ in 0..200 {
        if asked(&api).await.len() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(asked(&api).await, ["/"]);

    // The job changes hands while the page is under way: another worker's
    // name is on it, and the first one cannot renew its lease.
    sqlx::query(
        "UPDATE jobs SET worker = gen_random_uuid(), lease_until = now() + interval '1 hour'
         WHERE id = $1",
    )
    .bind(job.as_uuid())
    .execute(&pool)
    .await
    .unwrap();
    // The first worker's fetch ends and its result is stored; the job
    // being another's, it writes nothing of the page into the crawl.
    let stored = "SELECT count(*) FROM results r JOIN job_items i ON i.request_id = r.request_id
                  WHERE i.job_id = $1";
    for _ in 0..300 {
        let results: i64 = sqlx::query_scalar(stored)
            .bind(job.as_uuid())
            .fetch_one(&pool)
            .await
            .unwrap();
        if results == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    work.stop().await;
    let items = api.job_items(&token, &id).await;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["state"], "running", "{items:?}");
    let reading: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM crawl_frontier WHERE job_id = $1 AND state = 'fetching'",
    )
    .bind(job.as_uuid())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(reading, 1);
    assert_eq!(asked(&api).await, ["/"]);

    // Whoever has the job now takes it up: the page was read, its result
    // is there, and what it links to is known from what was stored with
    // it. The crawl goes on along those links, never asks for the page a
    // second time, and never for the link nobody could see.
    sqlx::query("UPDATE jobs SET lease_until = now() - interval '1 second' WHERE id = $1")
        .bind(job.as_uuid())
        .execute(&pool)
        .await
        .unwrap();
    let restarted = api.restarted_state();
    let again = Background::worker_only(&restarted);
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(done["crawl"]["ended"], "completed");
    assert_eq!(done["crawl"]["fetched"], 3, "{done}");
    assert_eq!(done["crawl"]["skipped"]["hidden"], 1, "{done}");
    assert_eq!(asked(&api).await, ["/", "/s/1", "/s/2"]);
    let items = api.job_items(&token, &id).await;
    assert_eq!(paths(&items), ["/", "/s/1", "/s/2"]);
    assert!(items.iter().all(|item| item["state"] == "succeeded"));
    // What was stored for the hand-over is not kept beyond it.
    let kept: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM results r JOIN job_items i ON i.request_id = r.request_id
         WHERE i.job_id = $1 AND r.reading IS NOT NULL",
    )
    .bind(job.as_uuid())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(kept, 0);
    again.stop().await;
    api.shut_down().await;
}

/// A page whose document could not be read is no page without links: its item
/// names what is missing, whatever the crawl asked to have extracted, and the
/// crawl counts it with the pages it could not read. Where the browser brought
/// the links all the same, the crawl goes on along them.
#[tokio::test]
async fn a_page_whose_document_could_not_be_read_is_counted_as_failed_and_says_so() {
    let mut api = Api::start_with(2, 149, BROWSER_FAST, quick).await;
    let site = [
        leaf("/", &["/lost", "/linked", "/end"]),
        leaf("/linked", &["/found"]),
        leaf("/found", &[]),
        leaf("/end", &[]),
    ];
    show(&api, &site);
    let unread = |links: Value| {
        json!({
            "dom_html": null, "links": links,
            "missing": [{ "what": "dom_html", "reason": "unreadable" }],
        })
    };
    api.lab.chromium.with(|sidecar| {
        sidecar.pages.insert(Api::url("/lost"), unread(Value::Null));
        sidecar
            .pages
            .insert(Api::url("/linked"), unread(site[1].seen()));
    });
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let work = api.work();
    for include in [json!(["headers"]), json!(["extract"])] {
        let body = json!({
            "type": "crawl", "seeds": [Api::url("/")],
            "defaults": { "level": 3, "include": include },
        });
        let reply = api.post(&token, "/v1/jobs", &body).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
        let id = reply.json()["id"].as_str().unwrap().to_owned();
        let done = api.job_until(&token, &id, ended).await;
        // An item says how its fetch ended, and the site answered: it
        // succeeds, as an error page's does. The crawl counts what it could
        // read, and it could take nothing from this page.
        assert_eq!(done["state"], "succeeded", "{done}");
        assert_eq!(done["crawl"]["fetched"], 4, "{done}");
        assert_eq!(done["crawl"]["failed"], 1, "{done}");

        let items = api.job_items(&token, &id).await;
        let of = |path: &str| items.iter().find(|item| path_of(item) == path).unwrap();
        let lacks = json!([{ "what": "extract", "reason": "unreadable" }]);
        let lost = of("/lost");
        assert_eq!(lost["state"], "succeeded", "{lost}");
        assert_eq!(lost["outcome"], "ok", "{lost}");
        assert_eq!(lost["result"]["missing"], lacks, "{lost}");
        assert_eq!(lost["crawl"]["links"], Value::Null, "{lost}");
        assert_eq!(lost["crawl"]["content_hash"], Value::Null, "{lost}");
        let linked = of("/linked");
        assert_eq!(linked["result"]["missing"], lacks, "{linked}");
        assert_eq!(linked["crawl"]["links"]["found"], 1, "{linked}");
        // A page that was read and links to nothing lacks nothing.
        let end = of("/end");
        assert_eq!(end["result"]["missing"], json!([]), "{end}");
        assert_eq!(end["crawl"]["links"]["found"], 0, "{end}");
        assert_eq!(of("/found")["crawl"]["found_on"], Api::url("/linked"));
    }
    work.stop().await;
    api.shut_down().await;
}

/// The same at level 1, for a page whose result was stored when the crawl
/// changed hands: whoever takes it up is told by what the result keeps that
/// Kage failed to read the document.
#[tokio::test]
async fn a_page_that_kage_failed_to_read_is_counted_so_by_who_takes_the_crawl_over() {
    let mut api = Api::start_with(2, 149, FAST, quick).await;
    serve(&api, &[leaf("/", &["/s/1"])], Duration::ZERO).await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let pool = api.lab.store().pool().clone();
    // No page is known that Kage fails to read: the result is made one of such
    // a page, and the job is another's, as the result is written.
    for statement in [
        r#"CREATE FUNCTION unread() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN
             NEW.reading := jsonb_build_object('final_url', NEW.final_url, 'unread', true);
             NEW.visit := COALESCE(NEW.visit, '{}') || jsonb_build_object('missing',
                 '[{"what": "extract", "reason": "unreadable"}]'::jsonb);
             UPDATE jobs SET worker = gen_random_uuid(),
                             lease_until = now() + interval '1 hour';
             RETURN NEW;
         END $$"#,
        "CREATE TRIGGER unread BEFORE INSERT ON results FOR EACH ROW
         EXECUTE FUNCTION unread()",
    ] {
        sqlx::raw_sql(statement).execute(&pool).await.unwrap();
    }
    let body = json!({
        "type": "crawl", "seeds": [Api::url("/")], "defaults": { "level": 1 },
    });
    let reply = api.post(&token, "/v1/jobs", &body).await;
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();
    for tries in 0.. {
        if count(&api, "results").await == 1 {
            break;
        }
        assert!(tries < 600, "the page was not read");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    work.stop().await;
    assert_eq!(api.job_items(&token, &id).await[0]["state"], "running");

    sqlx::query("UPDATE jobs SET lease_until = now() - interval '1 second'")
        .execute(&pool)
        .await
        .unwrap();
    let restarted = api.restarted_state();
    let again = Background::worker_only(&restarted);
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(done["crawl"]["fetched"], 0, "{done}");
    assert_eq!(done["crawl"]["failed"], 1, "{done}");
    let items = api.job_items(&token, &id).await;
    assert_eq!(
        items[0]["result"]["missing"],
        json!([{ "what": "extract", "reason": "unreadable" }])
    );
    assert_eq!(items[0]["crawl"]["links"], Value::Null, "{items:?}");
    assert_eq!(asked(&api).await, ["/"]);
    again.stop().await;
    api.shut_down().await;
}

#[tokio::test]
async fn a_crawl_waits_out_what_holds_its_site_and_ends_at_its_deadline() {
    // A site that turns its reader away after the first page: the
    // breaker opens after two blocks and the crawl waits for it.
    let rules = "defaults: { pacing: fast, active_hours: ignore, retries: 1, \
                 breaker_threshold: 2, breaker_pause: 30m }\ndomains: {}\n";
    let mut api = Api::start_with(3, 149, rules, quick).await;
    serve(&api, &[leaf("/", &["/wall", "/after"])], Duration::ZERO).await;
    Mock::given(method("GET"))
        .and(path("/wall"))
        .respond_with(
            ResponseTemplate::new(403)
                .insert_header("server", "cloudflare")
                .insert_header("cf-ray", "8f1-FRA")
                .set_body_raw(
                    "<html><head><title>Attention Required! | Cloudflare</title></head><body>\
                     <h1>Sorry, you have been blocked</h1><p>Cloudflare Ray ID: 8f1</p></body></html>",
                    "text/html; charset=utf-8",
                ),
        )
        .mount(&api.lab.site)
        .await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let body = json!({
        "type": "crawl", "seeds": [Api::url("/")], "defaults": { "level": 1 },
    });
    let reply = api.post(&token, "/v1/jobs", &body).await;
    let id = reply.json()["id"].as_str().unwrap().to_owned();

    let work = api.work();
    // The page behind the wall failed on two personas; what is left is
    // not failed for it: the crawl waits for the site, in nobody's hands.
    let paused = api
        .job_until(&token, &id, |job| job["state"] == "paused")
        .await;
    assert_eq!(paused["paused"]["reason"], "domain_paused", "{paused}");
    assert!(paused["paused"]["until"].is_string());
    assert_eq!(paused["items"]["succeeded"], 1);
    assert_eq!(paused["items"]["failed"], 1);
    assert_eq!(paused["crawl"]["failed"], 1);
    assert_eq!(paused["crawl"]["ended"], Value::Null);
    // The page after the wall waits for the site: it is not being read,
    // and it was asked of nobody (F139, crawl-08: `fetching: 1` and a page
    // of `pages` for as long as it waited).
    assert_eq!(paused["crawl"]["fetching"], 0, "{paused}");
    assert_eq!(paused["crawl"]["pages"], 2, "{paused}");
    assert_eq!(paused["crawl"]["waiting"], 1, "{paused}");
    let seen = asked(&api).await;
    assert_eq!(seen, ["/", "/wall", "/wall"]);
    // The page after the wall was asked of nobody.
    let items = api.job_items(&token, &id).await;
    assert_eq!(items[1]["state"], "failed");
    assert_eq!(items[1]["outcome"], "forbidden");
    assert_eq!(items[1]["crawl"]["reached"], Value::Null);

    // Past its deadline it ends with what it has, and says why it stopped.
    sqlx::query("UPDATE jobs SET deadline = now() - interval '1 second' WHERE id = $1::uuid")
        .bind(&id)
        .execute(api.lab.store().pool())
        .await
        .unwrap();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "partial", "{done}");
    assert_eq!(done["crawl"]["ended"], "expired");
    assert_eq!(asked(&api).await.len(), 3);
    let items = api.job_items(&token, &id).await;
    let last = items.last().unwrap();
    if last["url"] == Api::url("/after") {
        assert_eq!(last["state"], "failed", "{last}");
        assert_eq!(last["error"], "expired: domain_paused");
    }
    work.stop().await;
    api.shut_down().await;
}

/// F360: a crawl whose deadline came before it was through did not succeed,
/// also when no item of it failed. One whose only page was being read then
/// has that page and is `partial`; one that read nothing has no items and is
/// `failed`, for its webhook too. Both say why.
#[tokio::test]
async fn a_crawl_that_expires_with_pages_left_does_not_succeed() {
    let mut api = Api::start_with(1, 149, FAST, |config| {
        quick(config);
        // Less than a configuration may say: the test does not wait a minute.
        config.jobs.max_age = HumanDuration::new(Duration::from_secs(6));
        config.jobs.max_running = 1;
        config.webhooks.allowed_origins = vec!["https://hooks.example".to_owned()];
    })
    .await;
    serve(&api, &small_site(), Duration::from_secs(14)).await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let crawl = async || -> String {
        let crawl = json!({
            "type": "crawl", "seeds": [Api::url("/")],
            "defaults": { "level": 1, "pacing": crawl_one_seat() },
            "webhook": { "url": "https://hooks.example/kage", "secret": "s".repeat(32) },
        });
        let created = api.post(&token, "/v1/jobs", &crawl).await;
        assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
        created.json()["id"].as_str().unwrap().to_owned()
    };
    // Its first page takes 14 seconds, and its deadline comes after six.
    // The other waits for its place meanwhile. No webhook is sent: what
    // would be is looked at in the store.
    let work = Background::worker_only(&api.state);
    let reading = crawl().await;
    api.job_until(&token, &reading, |job| job["crawl"]["fetching"] == 1)
        .await;
    let waiting = crawl().await;
    for (id, state, succeeded, event) in [
        (&waiting, "failed", 0, "job.failed"),
        (&reading, "partial", 1, "job.completed"),
    ] {
        let done = api.job_until(&token, id, ended).await;
        assert_eq!(done["state"], state, "{done}");
        assert_eq!(done["error"], "expired: waiting", "{done}");
        assert_eq!(done["crawl"]["ended"], "expired", "{done}");
        assert_eq!(done["items"]["succeeded"], succeeded, "{done}");
        assert_eq!(done["items"]["failed"], 0, "{done}");
        let mut told: Vec<(String, String)> = Vec::new();
        for _ in 0..200 {
            told = sqlx::query_as(
                "SELECT event, body::jsonb #>> '{job,state}' FROM webhook_deliveries
                 WHERE job_id = $1::uuid",
            )
            .bind(id)
            .fetch_all(api.lab.store().pool())
            .await
            .unwrap();
            if !told.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(told, [(event.to_owned(), state.to_owned())]);
    }
    assert_eq!(asked(&api).await, ["/"]);
    work.stop().await;
    api.shut_down().await;
}

/// F360: a crawl whose key was disabled may have had more to read, so that it
/// is `partial` when all it read succeeded, and says that it `failed`, though
/// it had not begun to read (F502). A batch has an item for each of
/// its pages: when they all succeeded, so did it, whatever its key, and says
/// no error (F608).
#[tokio::test]
async fn a_disabled_key_leaves_a_crawl_partial_and_a_batch_that_was_read_whole() {
    let mut api = Api::start_with(1, 149, FAST, quick).await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let mut jobs = Vec::new();
    for (job, state) in [
        (
            json!({ "type": "crawl", "seeds": [Api::url("/")], "defaults": { "level": 1 } }),
            ("partial", Some("key_disabled")),
        ),
        (
            json!({ "type": "batch", "urls": [Api::url("/")], "defaults": { "level": 1 } }),
            ("succeeded", None),
        ),
    ] {
        let created = api.post(&token, "/v1/jobs", &job).await;
        assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
        jobs.push((created.json()["id"].as_str().unwrap().to_owned(), state));
    }
    // One page of each is read and written down, and nothing is open.
    let pool = api.lab.store().pool();
    for change in [
        "INSERT INTO job_items (id, job_id, seq, state, input, created_at)
         SELECT gen_random_uuid(), id, 0, 'queued', '{}', now() FROM jobs WHERE kind = 'crawl'",
        "UPDATE job_items SET state = 'succeeded', finished_at = now()",
        "UPDATE jobs SET items_total = 1, items_succeeded = 1",
        "UPDATE api_keys SET disabled_at = now()",
    ] {
        sqlx::query(change).execute(pool).await.unwrap();
    }
    let work = api.work();
    for (id, (state, error)) in jobs {
        let mut end: Option<(String, Option<String>)> = None;
        for _ in 0..200 {
            end = sqlx::query_as(
                "SELECT state, error FROM jobs WHERE id = $1::uuid AND finished_at IS NOT NULL",
            )
            .bind(&id)
            .fetch_optional(pool)
            .await
            .unwrap();
            if end.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(end, Some((state.to_owned(), error.map(str::to_owned))));
    }
    let ended: Option<String> =
        sqlx::query_scalar("SELECT crawl #>> '{progress,ended}' FROM jobs WHERE kind = 'crawl'")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(ended.as_deref(), Some("failed"));
    work.stop().await;
    api.shut_down().await;
}

/// QA round four's sched-03 for a crawl (F240): under `domain_concurrency:
/// 1` a page whose retry may not have the site's one visitor (it failed on
/// it) waits for that visit to end, ten minutes after its last page. The
/// crawl's other pages do not wait with it: the visitor reads them, and the
/// crawl is `paused` `no_persona` only when nothing but the retry is left.
#[tokio::test]
async fn a_retry_that_waits_for_the_visit_to_end_does_not_hold_the_crawl() {
    let mut api = Api::start_with(2, 149, FAST, |config| {
        quick(config);
        config.scheduler.visit_idle = HumanDuration::new(Duration::from_mins(10));
    })
    .await;
    // The first link answers a server error once, then it is served.
    Mock::given(method("GET"))
        .and(path("/v1"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&api.lab.site)
        .await;
    let site = [
        leaf("/", &["/v1", "/v2", "/v3"]),
        leaf("/v1", &[]),
        leaf("/v2", &[]),
        leaf("/v3", &[]),
    ];
    serve(&api, &site, Duration::ZERO).await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let one_seat = json!({ "custom": {
        "gap_ms": { "dist": "uniform", "min": 200, "max": 200 },
        "burst_pages": { "min": 50, "max": 50 },
        "burst_break_ms": { "dist": "uniform", "min": 0, "max": 0 },
        "daily_cap_per_persona_per_domain": 100_000,
        "domain_concurrency": 1,
        "domain_rpm": 1000,
    } });
    let body = json!({
        "type": "crawl", "seeds": [Api::url("/")], "max_depth": 1,
        "defaults": { "level": 1, "max_retries": 1, "pacing": one_seat },
    });
    let reply = api.post(&token, "/v1/jobs", &body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();

    // Only the retry waits: the crawl is given back once the others are
    // read.
    let paused = api
        .job_until(&token, &id, |job| job["state"] == "paused")
        .await;
    assert_eq!(paused["paused"]["reason"], "no_persona", "{paused}");
    assert_eq!(paused["items"]["succeeded"], 3, "{paused}");
    let items = api.job_items(&token, &id).await;
    assert_eq!(items.len(), 4, "{items:?}");
    let state = |page: &str| {
        items
            .iter()
            .find(|item| path_of(item) == page)
            .map(|item| item["state"].clone())
    };
    assert_eq!(state("/v1"), Some(json!("queued")), "{items:?}");
    for page in ["/", "/v2", "/v3"] {
        assert_eq!(state(page), Some(json!("succeeded")), "{items:?}");
    }
    // One visitor read the site, the one the first link failed on.
    let mut visitors = BTreeSet::new();
    for item in &items {
        visitors.extend(personas_of(&api, item["request_id"].as_str().unwrap()).await);
    }
    assert_eq!(visitors.len(), 1, "{visitors:?}");
    let read = asked(&api).await;
    assert_eq!(
        read.iter().filter(|page| *page == "/v1").count(),
        1,
        "{read:?}"
    );

    api.call(
        Method::POST,
        &format!("/v1/jobs/{id}/cancel"),
        Some(&token),
        None,
    )
    .await;
    api.job_until(&token, &id, ended).await;
    work.stop().await;
    api.shut_down().await;
}

/// One seat on the site, for a crawl's pages.
fn crawl_one_seat() -> Value {
    json!({ "custom": {
        "gap_ms": { "dist": "uniform", "min": 200, "max": 200 },
        "burst_pages": { "min": 50, "max": 50 },
        "burst_break_ms": { "dist": "uniform", "min": 0, "max": 0 },
        "daily_cap_per_persona_per_domain": 100_000,
        "domain_concurrency": 1,
        "domain_rpm": 1000,
    } })
}

/// Review of #109 (F240) for a crawl: the page whose retry waits by
/// itself for its visitor's visit is asked again as soon as that visitor
/// is turned away from the next page of its place (a block ends its visit
/// and cools it): the next page and the retry go to the other persona at
/// once, and the crawl ends instead of waiting ten minutes.
#[tokio::test]
async fn a_crawls_retry_that_waits_by_itself_asks_again_when_its_visitor_leaves() {
    let mut api = Api::start_with(2, 149, FAST, |config| {
        quick(config);
        config.scheduler.visit_idle = HumanDuration::new(Duration::from_mins(10));
    })
    .await;
    Mock::given(method("GET"))
        .and(path("/v1"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&api.lab.site)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2"))
        .respond_with(ResponseTemplate::new(403).set_body_raw(
            "<html><head><title>Attention Required! | Cloudflare</title></head>\
             <body><h1>Sorry, you have been blocked</h1>\
             <p>You are unable to access this site. Cloudflare Ray ID: 8f1</p></body></html>",
            "text/html; charset=utf-8",
        ))
        .up_to_n_times(1)
        .mount(&api.lab.site)
        .await;
    let site = [
        leaf("/", &["/v1", "/v2", "/v3"]),
        leaf("/v1", &[]),
        leaf("/v2", &[]),
        leaf("/v3", &[]),
    ];
    serve(&api, &site, Duration::ZERO).await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let body = json!({
        "type": "crawl", "seeds": [Api::url("/")], "max_depth": 1,
        "defaults": { "level": 1, "max_retries": 1, "pacing": crawl_one_seat() },
    });
    let reply = api.post(&token, "/v1/jobs", &body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();

    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(done["items"]["succeeded"], 4, "{done}");
    let items = api.job_items(&token, &id).await;
    let v1 = items.iter().find(|item| path_of(item) == "/v1").unwrap();
    let tried = personas_of(&api, v1["request_id"].as_str().unwrap()).await;
    assert_eq!(tried.len(), 2, "{tried:?}");
    // Asked again once, when its visitor left: the next visitor's own
    // pages ask nothing more (F268, resolved by #117).
    let claims: i32 =
        sqlx::query_scalar("SELECT claims FROM job_items WHERE request_id = $1::uuid")
            .bind(v1["request_id"].as_str().unwrap())
            .fetch_one(api.lab.store().pool())
            .await
            .unwrap();
    assert_eq!(claims, 2);
    let read = asked(&api).await;
    assert_eq!(
        read.iter().filter(|page| *page == "/v1").count(),
        2,
        "{read:?}"
    );
    work.stop().await;
    api.shut_down().await;
}

/// F268 for a crawl: a failure at a persona's proxy ends its visits of every
/// site, so that it asks a page whose retry waits for one of them again,
/// whatever site of the crawl the failure was on. The other site is paused
/// until the retry waits; then the two personas that may read it (the third
/// is its scout) fail at their proxies, the retry's visitor among them. The
/// retry goes to the third at once instead of ten minutes later.
#[tokio::test]
async fn a_proxy_failure_on_another_site_asks_a_crawls_waiting_retry_again() {
    const OTHER: &str = "shop.other.test";
    let mut api = Api::start_with(3, 149, FAST, |config| {
        quick(config);
        config.scheduler.visit_idle = HumanDuration::new(Duration::from_mins(10));
    })
    .await;
    let elsewhere = format!("http://{OTHER}/open");
    show(&api, &[leaf("/v1", &[])]);
    api.lab.chromium.with(|sidecar| {
        sidecar
            .next_pages
            .push_back(json!({ "status": 503, "final_url": Api::url("/v1") }));
        sidecar.pages.insert(
            elsewhere.clone(),
            json!({
                "status": null,
                "error": {
                    "code": "proxy_failed",
                    "message": "net::ERR_PROXY_CONNECTION_FAILED",
                    "net_error": "ERR_PROXY_CONNECTION_FAILED",
                },
            }),
        );
    });
    let site = kage_crawl::site::of_host(OTHER);
    let rules = BreakerRules {
        threshold: 1,
        pause: Duration::from_hours(1),
        max_pause: Duration::from_hours(6),
        trial_timeout: Duration::from_mins(10),
    };
    api.lab
        .backend
        .breaker_block(OTHER, &rules, Timestamp::now())
        .await
        .unwrap();
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let body = json!({
        "type": "crawl", "seeds": [Api::url("/v1"), elsewhere], "max_depth": 0,
        "defaults": { "level": 3, "max_retries": 1, "pacing": crawl_one_seat() },
    });
    let reply = api.post(&token, "/v1/jobs", &body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();

    // Both wait: the retry for its visitor's visit, the other site's page
    // for the pause.
    let paused = api
        .job_until(&token, &id, |job| job["state"] == "paused")
        .await;
    assert_eq!(paused["paused"]["reason"], "no_persona", "{paused}");
    let items = api.job_items(&token, &id).await;
    assert_eq!(items.len(), 2, "{items:?}");
    assert!(items.iter().all(|item| item["state"] == "queued"));
    let of_page = |items: &[Value], at: &str| {
        let item = items.iter().find(|item| item["url"] == at).unwrap();
        item.clone()
    };
    let retry = of_page(&items, &Api::url("/v1"));
    let retry = retry["request_id"].as_str().unwrap().to_owned();
    let visitor = personas_of(&api, &retry).await;
    assert_eq!(visitor.len(), 1, "{visitor:?}");
    let scout = api
        .lab
        .personas
        .iter()
        .find(|persona| persona.id.to_string() != visitor[0])
        .unwrap()
        .id;
    api.lab
        .backend
        .set_scout(&site, scout, Timestamp::now())
        .await
        .unwrap();

    // The pause is over, and the crawl comes back for the other site.
    let pool = api.lab.store().pool().clone();
    sqlx::query("DELETE FROM domain_breakers")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE job_items SET not_before = now() - interval '1 second'
         WHERE job_id = $1::uuid AND waits_for = 'domain_paused'",
    )
    .bind(&id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE jobs SET paused_until = now() - interval '1 second' WHERE id = $1::uuid")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    let done = api.job_until(&token, &id, ended).await;
    let items = api.job_items(&token, &id).await;
    let other = of_page(&items, &elsewhere);
    assert_eq!(other["error"], "proxy_failed", "{done} {items:?}");
    let failed = personas_of(&api, other["request_id"].as_str().unwrap()).await;
    assert_eq!(failed.len(), 2, "{failed:?}");
    assert!(failed.contains(&visitor[0]), "{failed:?}");
    let read = of_page(&items, &Api::url("/v1"));
    assert_eq!(read["state"], "succeeded", "{done} {items:?}");
    let tried = personas_of(&api, &retry).await;
    assert_eq!(tried, [visitor[0].clone(), scout.to_string()]);
    work.stop().await;
    api.shut_down().await;
}

/// Review of #109 (F240) for a crawl with two visitors: a page whose retry
/// waits by itself (it may have neither the persona that tried it nor the
/// other place's visitor, both visits go on, and the third persona has no
/// seat on the site) is asked again only by a page of its own place. The
/// other place's visitor reads on without asking it again: the item is
/// sent once (`claims`), and the crawl is given back with it alone left.
#[tokio::test]
async fn a_crawls_retry_is_not_asked_again_by_the_other_places_pages() {
    let mut api = Api::start_with(3, 149, FAST, |config| {
        quick(config);
        config.scheduler.visit_idle = HumanDuration::new(Duration::from_mins(10));
    })
    .await;
    Mock::given(method("GET"))
        .and(path("/c0"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&api.lab.site)
        .await;
    // The page that fails is known only from the second place's first page:
    // by then each place has its visitor, so the retry may have neither, and
    // both seats are taken, however slowly anything runs. The other place has
    // pages to read after it.
    let links = [
        "/c1", "/c2", "/c3", "/c4", "/c5", "/c6", "/c7", "/c8", "/c9",
    ];
    let mut site = vec![leaf("/", &links), leaf("/c0", &[]), leaf("/c2", &["/c0"])];
    let others = links.iter().filter(|link| **link != "/c2");
    site.extend(others.map(|link| leaf(link, &[])));
    serve(&api, &site, Duration::ZERO).await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let two_seats = json!({ "custom": {
        "gap_ms": { "dist": "uniform", "min": 200, "max": 200 },
        "burst_pages": { "min": 50, "max": 50 },
        "burst_break_ms": { "dist": "uniform", "min": 0, "max": 0 },
        "daily_cap_per_persona_per_domain": 100_000,
        "domain_concurrency": 2,
        "domain_rpm": 1000,
    } });
    let body = json!({
        "type": "crawl", "seeds": [Api::url("/")], "max_depth": 2, "visitors": 2,
        "defaults": { "level": 1, "max_retries": 1, "pacing": two_seats },
    });
    let reply = api.post(&token, "/v1/jobs", &body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();

    let paused = api
        .job_until(&token, &id, |job| job["state"] == "paused")
        .await;
    assert_eq!(paused["paused"]["reason"], "no_persona", "{paused}");
    assert_eq!(paused["items"]["succeeded"], 10, "{paused}");
    let items = api.job_items(&token, &id).await;
    let retry = items.iter().find(|item| path_of(item) == "/c0").unwrap();
    assert_eq!(retry["state"], "queued", "{items:?}");
    // Both visitors read the site.
    let mut visitors = BTreeSet::new();
    for request in items.iter().filter_map(|item| item["request_id"].as_str()) {
        visitors.extend(personas_of(&api, request).await);
    }
    assert_eq!(visitors.len(), 2, "{visitors:?}");
    // Sent once: none of the other place's pages asked it again.
    let claims: i32 =
        sqlx::query_scalar("SELECT claims FROM job_items WHERE request_id = $1::uuid")
            .bind(retry["request_id"].as_str().unwrap())
            .fetch_one(api.lab.store().pool())
            .await
            .unwrap();
    assert_eq!(claims, 1);
    let read = asked(&api).await;
    assert_eq!(
        read.iter().filter(|page| *page == "/c0").count(),
        1,
        "{read:?}"
    );

    api.call(
        Method::POST,
        &format!("/v1/jobs/{id}/cancel"),
        Some(&token),
        None,
    )
    .await;
    api.job_until(&token, &id, ended).await;
    work.stop().await;
    api.shut_down().await;
}

/// Review of #109 (F240) and F268 for a crawl: a crawl given back says the
/// reason and the time of the first of its waits. A retry waits by itself
/// for the visit's end, ten minutes ahead; then the key's pages for the day
/// are spent, and the next page waits for midnight. The retry was counted
/// already: the crawl comes back for it, the retry is sent while the day is
/// spent and no other page is, and at the crawl's deadline each of the two
/// says what it waited for.
#[tokio::test]
async fn a_crawl_given_back_gives_the_reason_of_the_time_it_gives() {
    let mut api = Api::start_with(2, 149, FAST, |config| {
        quick(config);
        config.scheduler.visit_idle = HumanDuration::new(Duration::from_mins(10));
    })
    .await;
    Mock::given(method("GET"))
        .and(path("/v1"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&api.lab.site)
        .await;
    let site = [
        leaf("/", &["/v1", "/v2", "/v3"]),
        leaf("/v1", &[]),
        leaf("/v2", &[]),
        leaf("/v3", &[]),
    ];
    serve(&api, &site, Duration::ZERO).await;
    let (_key, token) = api
        .key_with(
            &[Scope::Jobs, Scope::Crawl],
            KeyLimits {
                daily_page_budget: Some(2),
                ..common::ROOMY
            },
        )
        .await;
    let body = json!({
        "type": "crawl", "seeds": [Api::url("/")], "max_depth": 1,
        "defaults": { "level": 1, "max_retries": 1, "pacing": crawl_one_seat() },
    });
    common::clear_of_midnight().await;
    let reply = api.post(&token, "/v1/jobs", &body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();

    let paused = api
        .job_until(&token, &id, |job| job["state"] == "paused")
        .await;
    let time = |value: &Value| -> Timestamp { value.as_str().unwrap().parse().unwrap() };
    let left = |items: &[Value], page: &str| {
        items
            .iter()
            .find(|item| path_of(item) == page)
            .unwrap()
            .clone()
    };
    let items = api.job_items(&token, &id).await;
    let (retry, next) = (left(&items, "/v1"), left(&items, "/v2"));
    let midnight = time(&next["not_before"]);
    assert_eq!(midnight, utc_midnight(utc_day(midnight)), "{items:?}");
    // In the day's last ten minutes the budget comes back first.
    let first = time(&retry["not_before"]);
    let (until, reason) = if first < midnight {
        (first, "no_persona")
    } else {
        (midnight, "budget_exhausted")
    };
    assert_eq!(time(&paused["paused"]["until"]), until, "{paused}");
    assert_eq!(paused["paused"]["reason"], reason, "{paused}");
    let read = asked(&api).await;
    assert_eq!(read, ["/", "/v1"], "{read:?}");

    // The retry's time comes, the day still spent.
    let pool = api.lab.store().pool().clone();
    let claims = async || -> Vec<i32> {
        sqlx::query_scalar("SELECT claims FROM job_items WHERE job_id = $1::uuid ORDER BY seq")
            .bind(&id)
            .fetch_all(&pool)
            .await
            .unwrap()
    };
    let before = claims().await;
    assert_eq!(before.len(), 3, "{items:?}");
    sqlx::query(
        "UPDATE job_items SET not_before = now() - interval '1 second'
         WHERE job_id = $1::uuid AND seq = 1",
    )
    .bind(&id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE jobs SET paused_until = now() - interval '1 second' WHERE id = $1::uuid")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    let mut sent = before.clone();
    for _ in 0..400 {
        sent = claims().await;
        if sent[1] > before[1] {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(sent, [before[0], before[1] + 1, before[2]]);

    // The deadline: each says its own reason.
    api.job_until(&token, &id, |job| job["state"] == "paused")
        .await;
    sqlx::query(
        "UPDATE jobs SET deadline = now() - interval '1 second',
                         paused_until = now() - interval '1 second'
         WHERE id = $1::uuid",
    )
    .bind(&id)
    .execute(&pool)
    .await
    .unwrap();
    let done = api.job_until(&token, &id, ended).await;
    let items = api.job_items(&token, &id).await;
    assert_eq!(
        left(&items, "/v1")["error"],
        "expired: no_persona",
        "{done} {items:?}"
    );
    assert_eq!(
        left(&items, "/v2")["error"],
        "expired: budget_exhausted",
        "{items:?}"
    );
    work.stop().await;
    api.shut_down().await;
}

/// F240 when the crawl changes hands: the worker that takes it up again
/// finds a page whose retry waits for the visit to end. It waits by itself
/// again, and the crawl's other pages are read meanwhile.
#[tokio::test]
async fn a_retry_that_waits_for_the_visit_waits_by_itself_after_the_crawl_changed_hands() {
    let mut api = Api::start_with(2, 149, FAST, |config| {
        quick(config);
        config.scheduler.visit_idle = HumanDuration::new(Duration::from_mins(10));
    })
    .await;
    Mock::given(method("GET"))
        .and(path("/v1"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&api.lab.site)
        .await;
    let site = [
        leaf("/", &["/v1", "/v2", "/v3"]),
        leaf("/v1", &[]),
        leaf("/v2", &[]),
        leaf("/v3", &[]),
    ];
    serve(&api, &site, Duration::ZERO).await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    // A gap of three seconds: the next page waits for it while the first
    // link's retry waits for the visit to end.
    let one_seat = json!({ "custom": {
        "gap_ms": { "dist": "uniform", "min": 3000, "max": 3000 },
        "burst_pages": { "min": 50, "max": 50 },
        "burst_break_ms": { "dist": "uniform", "min": 0, "max": 0 },
        "daily_cap_per_persona_per_domain": 100_000,
        "domain_concurrency": 1,
        "domain_rpm": 1000,
    } });
    let body = json!({
        "type": "crawl", "seeds": [Api::url("/")], "max_depth": 1,
        "defaults": { "level": 1, "max_retries": 1, "pacing": one_seat },
    });
    let reply = api.post(&token, "/v1/jobs", &body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();
    let mut waiting = false;
    for _ in 0..400 {
        let items = api.job_items(&token, &id).await;
        if items
            .iter()
            .any(|item| path_of(item) == "/v1" && item["not_before"].is_string())
        {
            waiting = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(waiting, "the first link's retry did not wait");

    // The server stops, and another takes the crawl up.
    work.stop().await;
    let restarted = api.restarted_state();
    let again = Background::worker_only(&restarted);
    let paused = api
        .job_until(&token, &id, |job| job["state"] == "paused")
        .await;
    assert_eq!(paused["items"]["succeeded"], 3, "{paused}");
    // What it waits for was kept (F268).
    assert_eq!(paused["paused"]["reason"], "no_persona", "{paused}");
    let items = api.job_items(&token, &id).await;
    let v1 = items.iter().find(|item| path_of(item) == "/v1").unwrap();
    assert_eq!(v1["state"], "queued", "{items:?}");
    let read = asked(&api).await;
    assert_eq!(
        read.iter().filter(|page| *page == "/v1").count(),
        1,
        "{read:?}"
    );

    api.call(
        Method::POST,
        &format!("/v1/jobs/{id}/cancel"),
        Some(&token),
        None,
    )
    .await;
    api.job_until(&token, &id, ended).await;
    again.stop().await;
    api.shut_down().await;
}

#[tokio::test]
async fn a_link_no_request_can_be_made_for_is_skipped_and_costs_no_page() {
    // F139 (crawl-07): two links of 9 000 characters and then a page. The
    // long ones failed `invalid_url`, each took a page of `max_pages`
    // without a request, and the page after them was never read.
    let mut api = Api::start_with(2, 149, FAST, quick).await;
    let long = |name: &str| -> &'static str {
        Box::leak(format!("/l-{name}-{}", "x".repeat(9000)).into_boxed_str())
    };
    serve(
        &api,
        &[
            leaf("/", &[long("one"), long("two"), "/real"]),
            leaf("/real", &[]),
        ],
        Duration::ZERO,
    )
    .await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let reply = api
        .post(
            &token,
            "/v1/jobs",
            &json!({
                "type": "crawl", "seeds": [Api::url("/")], "max_pages": 3, "max_depth": 1,
                "defaults": { "level": 1 },
            }),
        )
        .await;
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(done["crawl"]["skipped"]["invalid_url"], 2, "{done}");
    assert_eq!(done["crawl"]["pages"], 2, "{done}");
    assert_eq!(done["crawl"]["failed"], 0, "{done}");
    assert_eq!(done["crawl"]["ended"], "completed", "{done}");
    assert_eq!(asked(&api).await, ["/", "/real"]);
    let items = api.job_items(&token, &id).await;
    assert_eq!(paths(&items), ["/", "/real"]);
    work.stop().await;
    api.shut_down().await;
}

#[tokio::test]
async fn a_cancel_ends_the_pages_a_dead_worker_left_running() {
    // F157: a crawl whose worker died while a page of it was `running`
    // in the scheduler (here the page after a wall, waiting for the
    // site). The cancel that comes before anybody took the crawl up ends
    // that page and its request `cancelled`, as it ends a batch's and a
    // flow's since F109.
    let rules = "defaults: { pacing: fast, active_hours: ignore, retries: 1, \
                 breaker_threshold: 2, breaker_pause: 30m }\ndomains: {}\n";
    let mut api = Api::start_with(3, 149, rules, quick).await;
    serve(&api, &[leaf("/", &["/wall", "/after"])], Duration::ZERO).await;
    Mock::given(method("GET"))
        .and(path("/wall"))
        .respond_with(
            ResponseTemplate::new(403)
                .insert_header("server", "cloudflare")
                .insert_header("cf-ray", "8f1-FRA")
                .set_body_raw(
                    "<html><head><title>Attention Required! | Cloudflare</title></head><body>\
                     <h1>Sorry, you have been blocked</h1><p>Cloudflare Ray ID: 8f1</p></body></html>",
                    "text/html; charset=utf-8",
                ),
        )
        .mount(&api.lab.site)
        .await;
    let token = api.key(&[Scope::Fetch, Scope::Jobs, Scope::Crawl]).await;
    let body = json!({
        "type": "crawl", "seeds": [Api::url("/")], "defaults": { "level": 1 },
    });
    let id = api.post(&token, "/v1/jobs", &body).await.json()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let work = api.work();
    api.job_until(&token, &id, |job| job["state"] == "paused")
        .await;
    work.stop().await;
    let items = api.job_items(&token, &id).await;
    let after = items
        .iter()
        .find(|item| path_of(item) == "/after")
        .expect("the page after the wall was begun")
        .clone();
    let request = after["request_id"].as_str().unwrap().to_owned();

    // What a worker that died leaves: the page `running` in its hands,
    // the job held by it and its lease run out.
    let pool = api.lab.store().pool();
    sqlx::query(
        "UPDATE job_items SET state = 'running', not_before = NULL WHERE request_id = $1::uuid",
    )
    .bind(&request)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE jobs SET state = 'running', paused_until = NULL, paused_reason = NULL, \
         worker = gen_random_uuid(), lease_until = now() - interval '1 second' \
         WHERE id = $1::uuid",
    )
    .bind(&id)
    .execute(pool)
    .await
    .unwrap();
    api.call(
        Method::POST,
        &format!("/v1/jobs/{id}/cancel"),
        Some(&token),
        None,
    )
    .await;

    let work = api.work();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "cancelled", "{done}");
    assert_eq!(done["items"]["pending"], 0, "{done}");
    assert_eq!(done["crawl"]["fetching"], 0, "{done}");
    let items = api.job_items(&token, &id).await;
    let after = items.iter().find(|item| path_of(item) == "/after").unwrap();
    assert_eq!(after["state"], "cancelled", "{after}");
    assert_eq!(after["error"], "cancelled", "{after}");
    let result = api.get(&token, &format!("/v1/results/{request}")).await;
    assert_eq!(result.status, StatusCode::OK, "{:?}", result.json());
    assert_eq!(result.json()["outcome"], "provider_error");
    assert_eq!(result.json()["reason"], "cancelled");
    // The page was asked of nobody.
    assert!(!asked(&api).await.iter().any(|seen| seen == "/after"));
    work.stop().await;
    api.shut_down().await;
}

/// QA round one's crawl-06 (F120): a link the browser answers by saving a
/// file ends its item with one request, by the reader, as the site's
/// answer: no other persona types it, the reader stays the reader, and the
/// next page is clicked from the tab, which still shows the page the link
/// stands on.
#[tokio::test]
async fn a_link_answered_with_a_file_is_one_request_and_the_tab_stays() {
    let mut api = Api::start_with(3, 149, BROWSER_FAST, quick).await;
    let site = vec![leaf("/", &["/bin", "/after"]), leaf("/after", &[])];
    show(&api, &site);
    api.lab.chromium.with(|sidecar| {
        // The sidecar's report of a click the browser answered by saving a
        // file (its parity tests pin it): aborted, no status, no document,
        // the click made and no entry report.
        sidecar.pages.insert(
            Api::url("/bin"),
            json!({
                "error": {
                    "code": "aborted",
                    "message": "the answer is a file",
                    "net_error": null,
                },
                "status": null, "title": null, "headers": [], "dom_html": null, "raw_body": null,
                "links": null, "download": { "file_name": null },
                // Over a redirect nothing names: no page sent the tab on.
                "documents": [Api::url("/bin"), Api::url("/bin.zip")],
                "documents_unanswered": [], "documents_truncated": false,
                "behavior": {
                    "seed": "5f1c0e9a7b3d2468", "profile_id": "3451761c17e3a615", "entry": null, "dwell_ms": 0, "moves": 1,
                    "positions": 10, "overshoots": 0, "clicks": 1, "notches": 0, "keys": 0,
                    "typos": 0, "wanders": 0, "patience_ms": null, "scroll_reached": null,
                    "scroll_ended_by": null,
                },
            }),
        );
    });
    let token = api.key(&[Scope::Jobs, Scope::Crawl, Scope::Fetch]).await;
    let body = json!({
        "type": "crawl", "seeds": [Api::url("/")], "max_depth": 1, "defaults": { "level": 3 },
    });
    let reply = api.post(&token, "/v1/jobs", &body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");

    let items = api.job_items(&token, &id).await;
    assert_eq!(paths(&items), ["/", "/bin", "/after"]);
    let file = items.iter().find(|item| path_of(item) == "/bin").unwrap();
    assert_eq!(
        (&file["state"], &file["outcome"], &file["error"]),
        (&json!("succeeded"), &json!("ok"), &Value::Null),
        "{file}"
    );
    let result = api
        .get(
            &token,
            &format!("/v1/results/{}", file["request_id"].as_str().unwrap()),
        )
        .await
        .json();
    assert_eq!(result["reason"], "download", "{result}");
    assert_eq!(result["attempts"].as_array().unwrap().len(), 1, "{result}");
    // One request for the file, by the reader; no other persona typed it.
    let navigations = api.lab.chromium.with(|sidecar| sidecar.navigated.clone());
    let to_file: Vec<&Value> = navigations
        .iter()
        .filter(|asked| asked["url"] == Api::url("/bin"))
        .collect();
    assert_eq!(to_file.len(), 1, "{to_file:?}");
    let reader = personas_of(&api, items[0]["request_id"].as_str().unwrap()).await;
    assert_eq!(
        personas_of(&api, file["request_id"].as_str().unwrap()).await,
        reader
    );
    // The page after it is clicked from the page the tab still shows.
    let after = items.iter().find(|item| path_of(item) == "/after").unwrap();
    assert_eq!(after["crawl"]["reached"], "click", "{after}");
    let asked_after = navigations
        .iter()
        .find(|asked| asked["url"] == Api::url("/after"))
        .unwrap();
    assert_eq!(asked_after["behavior"]["entry"]["from_url"], Api::url("/"));
    assert_eq!(
        personas_of(&api, after["request_id"].as_str().unwrap()).await,
        reader
    );
    assert_eq!(done["crawl"]["reached"]["typed"], 1, "{done}");
    work.stop().await;
    api.shut_down().await;
}

/// F53: a page a `deny` pattern names is not read by way of a redirect
/// either: `/go` leads to `/closed/door`. Levels 0 and 1 do not ask for it;
/// a browser follows by itself, and its page is dropped. Nothing of the page
/// is stored, and no link of it is followed.
#[tokio::test]
async fn a_redirect_to_what_deny_names_is_not_followed_and_its_page_not_kept() {
    for level in [0, 1, 3] {
        let mut api = Api::start_with(3, 149, BROWSER_FAST, quick).await;
        let closed = leaf("/closed/door", &["/behind"]);
        let site = vec![
            leaf("/", &["/go", "/after"]),
            closed.clone(),
            leaf("/behind", &[]),
            leaf("/after", &[]),
        ];
        serve(&api, &site, Duration::ZERO).await;
        Mock::given(method("GET"))
            .and(path("/go"))
            .respond_with(
                ResponseTemplate::new(302).insert_header("location", Api::url("/closed/door")),
            )
            .mount(&api.lab.site)
            .await;
        show(&api, &site);
        api.lab.chromium.with(|sidecar| {
            let hop = json!({
                "url": Api::url("/go"), "status": 302, "location": Api::url("/closed/door"),
            });
            sidecar.pages.insert(
                Api::url("/go"),
                json!({
                    "final_url": Api::url("/closed/door"), "redirects": [hop],
                    "dom_html": closed.html(), "links": closed.seen(),
                }),
            );
        });
        let token = api.key(&[Scope::Jobs, Scope::Crawl, Scope::Fetch]).await;
        let body = json!({
            "type": "crawl", "seeds": [Api::url("/")], "max_depth": 3,
            "deny": ["/closed/"], "defaults": { "level": level, "cache_ttl_s": 600 },
        });
        let reply = api.post(&token, "/v1/jobs", &body).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
        let id = reply.json()["id"].as_str().unwrap().to_owned();
        let work = api.work();
        let done = api.job_until(&token, &id, ended).await;

        let items = api.job_items(&token, &id).await;
        let read: BTreeSet<String> = paths(&items).into_iter().collect();
        let expected = ["/", "/after", "/go"].map(str::to_owned);
        assert_eq!(
            read,
            BTreeSet::from(expected),
            "level {level}: the crawl followed the links of a page it may not read"
        );
        assert_eq!(done["state"], "partial", "level {level}: {done}");
        let go = items.iter().find(|item| path_of(item) == "/go").unwrap();
        assert_eq!(
            (&go["state"], &go["outcome"], &go["error"]),
            (
                &json!("failed"),
                &json!("provider_error"),
                &json!("redirect_denied")
            ),
            "level {level}: {go}"
        );
        assert_eq!(done["crawl"]["failed"], 1, "level {level}: {done}");
        let result = api
            .get(
                &token,
                &format!("/v1/results/{}", go["request_id"].as_str().unwrap()),
            )
            .await
            .json();
        assert_eq!(
            (&result["outcome"], &result["reason"]),
            (&json!("provider_error"), &json!("redirect_denied")),
            "{result}"
        );
        assert_eq!(result["final_url"], Api::url("/closed/door"), "{result}");
        assert_eq!(result["attempts"].as_array().unwrap().len(), 1, "{result}");
        assert!(!result.to_string().contains("xclosedxdoor"), "{result}");
        // Nothing of it is stored, where the pages that may be read are,
        // and the cache holds only those.
        for (item, kept) in items.iter().map(|item| (item, path_of(item) != "/go")) {
            let request: uuid::Uuid = item["request_id"].as_str().unwrap().parse().unwrap();
            let stored: i64 =
                sqlx::query_scalar("SELECT count(*) FROM artifacts WHERE request_id = $1")
                    .bind(request)
                    .fetch_one(api.lab.store().pool())
                    .await
                    .unwrap();
            assert_eq!(stored > 0, kept, "level {level}: {item}");
        }
        let cached: i64 = sqlx::query_scalar("SELECT count(*) FROM response_cache")
            .fetch_one(api.lab.store().pool())
            .await
            .unwrap();
        assert_eq!(cached, 2, "level {level}");
        // The site was not asked for it where Kage follows the redirects.
        let sent = asked(&api).await;
        assert!(!sent.contains(&"/closed/door".to_owned()), "{sent:?}");
        if level < 3 {
            assert!(sent.contains(&"/go".to_owned()), "{sent:?}");
        }
        work.stop().await;
        api.shut_down().await;
    }
}

/// F53: an address a page's script only wrote into the address bar is what
/// the browser asks for when it goes back to that page and kept none of it.
/// A reader whose way back leads over one that may not be read types the
/// next address, whether the link stands on that page or on one behind it.
#[tokio::test]
async fn a_reader_does_not_go_back_over_an_address_that_may_not_be_read() {
    let view = "/closed/view";
    let one_behind = (
        vec![leaf("/", &["/open"]), leaf("/open", &["/one", "/two"])],
        "/two",
    );
    let two_behind = (
        vec![leaf("/", &["/open", "/two"]), leaf("/open", &["/one"])],
        "/two",
    );
    for (mut site, last) in [one_behind, two_behind] {
        let mut api = Api::start_with(2, 149, BROWSER_FAST, quick).await;
        site.extend([leaf("/one", &[]), leaf("/two", &[])]);
        show(&api, &site);
        api.lab.chromium.with(|sidecar| {
            let page = sidecar.pages.get_mut(&Api::url("/open")).unwrap();
            page["final_url"] = json!(Api::url(view));
            page["documents"] = json!([Api::url("/open")]);
        });
        let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
        let body = json!({
            "type": "crawl", "seeds": [Api::url("/")], "max_depth": 3,
            "deny": ["/closed/"], "defaults": { "level": 3 },
        });
        let reply = api.post(&token, "/v1/jobs", &body).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
        let id = reply.json()["id"].as_str().unwrap().to_owned();
        let work = api.work();
        let done = api.job_until(&token, &id, ended).await;
        assert_eq!(done["state"], "succeeded", "{done}");

        let items = api.job_items(&token, &id).await;
        let reached = by_path(&items, "reached");
        assert_eq!(reached["/open"], "click");
        // Its link is clicked while the page is open: nothing is loaded.
        assert_eq!(reached["/one"], "click");
        assert_eq!(reached[last], "typed");
        let navigated = api.lab.chromium.with(|sidecar| sidecar.navigated.clone());
        let entry = |path: &str| {
            let at = Api::url(path);
            let asked = navigated.iter().find(|asked| asked["url"] == at).unwrap();
            asked["behavior"]["entry"].clone()
        };
        assert_eq!(entry("/one")["from_url"], Api::url(view));
        assert_eq!(entry(last), Value::Null);
        work.stop().await;
        api.shut_down().await;
    }
}

/// What the browser was told of how to come to a page, each time it was
/// asked for it.
fn entries_to(api: &Api, path: &str) -> Vec<Value> {
    let at = Api::url(path);
    api.lab.chromium.with(|sidecar| {
        let asked = sidecar.navigated.iter().filter(|asked| asked["url"] == at);
        asked
            .map(|asked| asked["behavior"]["entry"].clone())
            .collect()
    })
}

/// Has the site answer the page the browser asks for after those of `before`
/// with a server error, whose script writes an address nobody looked at.
fn fails_once(api: &Api, before: &[&str]) {
    api.lab.chromium.with(|sidecar| {
        for path in before {
            let page = sidecar.pages[&Api::url(path)].clone();
            sidecar.next_pages.push_back(page);
        }
        sidecar
            .next_pages
            .push_back(json!({ "status": 503, "final_url": Api::url("/closed/view") }));
    });
}

/// F53: the page before is still in the tab of a page that took two attempts,
/// at an address nobody looked at: after it nothing is gone back over, and
/// the next address is typed. (The persona that tried makes the next attempt
/// too where the crawl reads in a session.)
#[tokio::test]
async fn nothing_is_gone_back_over_after_a_page_that_took_two_attempts() {
    let mut api = Api::start_with(2, 149, BROWSER_FAST, quick).await;
    let site = [
        leaf("/", &["/list"]),
        leaf("/list", &["/one", "/gone", "/two"]),
        leaf("/one", &[]),
        leaf("/gone", &[]),
        leaf("/two", &[]),
    ];
    show(&api, &site);
    fails_once(&api, &["/", "/list", "/one"]);
    let token = api
        .key(&[Scope::Jobs, Scope::Crawl, Scope::Fetch, Scope::Sessions])
        .await;
    let opened = api
        .post(&token, "/v1/sessions", &json!({ "id": "reads" }))
        .await;
    assert_eq!(opened.status, StatusCode::CREATED, "{:?}", opened.json());
    let body = json!({
        "type": "crawl", "seeds": [Api::url("/")], "max_depth": 3, "session_id": "reads",
        "defaults": { "level": 3, "max_retries": 1 },
    });
    let reply = api.post(&token, "/v1/jobs", &body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");

    let items = api.job_items(&token, &id).await;
    assert_eq!(paths(&items), ["/", "/list", "/one", "/gone", "/two"]);
    let gone = items.iter().find(|item| path_of(item) == "/gone").unwrap();
    let tried = personas_of(&api, gone["request_id"].as_str().unwrap()).await;
    assert_eq!(tried.len(), 2, "{gone}");
    assert_eq!(tried[0], tried[1], "the tab is another persona's: {gone}");
    // The first attempt went back to the list, the second was typed.
    let to_gone = entries_to(&api, "/gone");
    assert_eq!(to_gone[0]["from_url"], Api::url("/list"));
    assert_eq!(to_gone[0]["max_backs"], 1);
    assert_eq!(to_gone[1], Value::Null);
    assert_eq!(entries_to(&api, "/two"), [Value::Null]);
    work.stop().await;
    api.shut_down().await;
}

/// The third review of #124's follow-up: what the browser says of how far
/// the persona went back is what the crawl's record of the tab becomes.
/// Where it stood on the listing and found no link, what it went back over is
/// gone from the tab. Where it did not find the listing there, the tab holds
/// entries the crawl never saw, and nothing is gone back over, also where the
/// address it typed was answered with a file.
#[tokio::test]
async fn the_tab_is_what_the_browser_says_of_the_way_back() {
    for (written, file) in [(false, false), (false, true), (true, false), (true, true)] {
        let case = format!("written: {written}, file: {file}");
        let mut api = Api::start_with(2, 149, BROWSER_FAST, quick).await;
        let site = [
            leaf("/", &["/one", "/typed", "/after"]),
            leaf("/one", &[]),
            leaf("/typed", &[]),
            leaf("/after", &[]),
        ];
        show(&api, &site);
        api.lab.chromium.with(|sidecar| {
            if written {
                // Its script adds an entry once the page was read.
                let added = vec![Api::url("/closed/view")];
                sidecar.adds.insert(Api::url("/one"), added);
            } else {
                sidecar.unlinked.insert(Api::url("/typed"));
            }
            if file {
                let saved = json!({
                    "error": {
                        "code": "aborted",
                        "message": "the address led to no page: a download is starting",
                        "net_error": null,
                    },
                    "status": null, "title": null, "headers": [], "dom_html": null,
                    "raw_body": null, "links": null, "download": { "file_name": null },
                });
                sidecar.pages.insert(Api::url("/typed"), saved);
            }
        });
        let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
        let body = json!({
            "type": "crawl", "seeds": [Api::url("/")], "max_depth": 1,
            "defaults": { "level": 3 },
        });
        let reply = api.post(&token, "/v1/jobs", &body).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
        let id = reply.json()["id"].as_str().unwrap().to_owned();
        let work = api.work();
        let done = api.job_until(&token, &id, ended).await;
        assert_eq!(done["state"], "succeeded", "{case}: {done}");
        let items = api.job_items(&token, &id).await;
        assert_eq!(paths(&items), ["/", "/one", "/typed", "/after"], "{case}");
        let link = |max_backs: u32| json!({ "from_url": Api::url("/"), "max_backs": max_backs });
        assert_eq!(entries_to(&api, "/typed"), [link(1)], "{case}");
        let after = if written {
            Value::Null
        } else {
            // Behind the page that was typed, or open where a file was.
            link(u32::from(!file))
        };
        assert_eq!(entries_to(&api, "/after"), [after], "{case}");
        work.stop().await;
        api.shut_down().await;
    }
}

/// The review of #141: a page that sent the tab on by itself left an entry
/// behind the page it ended on, at an address nobody looked at, so nothing
/// is gone back over after it. A redirect leaves none, and neither does
/// Chrome's own try of https.
#[tokio::test]
async fn nothing_is_gone_back_over_after_a_page_that_sent_the_tab_on() {
    let [one, other, nothing] = ["/one", "/other", "/nc204"].map(Api::url);
    let secure = one.replace("http://", "https://");
    let hop = |from: &str, to: &str, status: u16| json!({ "url": from, "status": status, "location": to });
    for (documents, redirects, cut, certain) in [
        (vec![&one, &other], json!([]), false, false),
        // It ends on an answer with no content: the tab still shows the page.
        (vec![&one, &nothing], json!([]), false, false),
        (
            vec![&one, &other],
            json!([hop(&one, "/other", 302)]),
            false,
            true,
        ),
        (
            vec![&one, &secure, &one],
            json!([hop(&secure, &one, 307)]),
            false,
            true,
        ),
        (vec![&one], json!([]), false, true),
        (vec![&one], json!([]), true, false),
    ] {
        let case = format!("{documents:?} {redirects} {cut}");
        let mut api = Api::start_with(2, 149, BROWSER_FAST, quick).await;
        let site = [
            leaf("/", &["/one", "/after"]),
            leaf("/one", &[]),
            leaf("/after", &[]),
        ];
        show(&api, &site);
        api.lab.chromium.with(|sidecar| {
            let page = sidecar.pages.get_mut(&one).unwrap();
            page["final_url"] = json!(documents.last());
            page["documents"] = json!(documents);
            page["documents_truncated"] = json!(cut);
            page["redirects"] = redirects;
            if documents.last() == Some(&&nothing) {
                page["status"] = json!(204);
                page["dom_html"] = Value::Null;
            }
        });
        let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
        let body = json!({
            "type": "crawl", "seeds": [Api::url("/")], "max_depth": 1,
            "defaults": { "level": 3 },
        });
        let reply = api.post(&token, "/v1/jobs", &body).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
        let id = reply.json()["id"].as_str().unwrap().to_owned();
        let work = api.work();
        let done = api.job_until(&token, &id, ended).await;
        assert_eq!(done["items"]["succeeded"], 3, "{case}: {done}");
        let to_after = entries_to(&api, "/after");
        assert_eq!(to_after.len(), 1, "{case}");
        if certain {
            assert_eq!(to_after[0]["from_url"], Api::url("/"), "{case}");
            assert_eq!(to_after[0]["max_backs"], 1, "{case}");
        } else {
            assert_eq!(to_after[0], Value::Null, "{case}");
        }
        work.stop().await;
        api.shut_down().await;
    }
}

/// A crawl clicks its way from page to page with nothing set for it, and its
/// tab holds what a reader's would: the page it went back from is gone.
#[tokio::test]
async fn pages_are_clicked_by_default_and_the_tab_holds_what_a_readers_would() {
    let mut api = Api::start_with(2, 149, BROWSER_FAST, quick).await;
    let site = [
        leaf("/", &["/one", "/two"]),
        leaf("/one", &[]),
        leaf("/two", &[]),
    ];
    show(&api, &site);
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let body = json!({
        "type": "crawl", "seeds": [Api::url("/")], "max_depth": 1, "defaults": { "level": 3 },
    });
    let reply = api.post(&token, "/v1/jobs", &body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["items"]["succeeded"], 3, "{done}");
    assert_eq!(
        entries_to(&api, "/two"),
        [json!({ "from_url": Api::url("/"), "max_backs": 1 })]
    );
    let kept: Value = sqlx::query_scalar("SELECT crawl FROM jobs WHERE id = $1::uuid")
        .bind(&id)
        .fetch_one(api.lab.store().pool())
        .await
        .unwrap();
    let places = kept["slots"].as_object().unwrap().values();
    let tabs: Vec<&Value> = places.map(|places| &places[0]["tab"]).collect();
    assert_eq!(tabs, [&json!([0, 2])], "{kept}");
    work.stop().await;
    api.shut_down().await;
}

/// The review of #141: a page whose address was typed stands in the tab like
/// one that was clicked, and drops nothing of what the tab held.
#[tokio::test]
async fn pages_that_were_typed_stay_in_the_tab() {
    let mut api = Api::start_with(2, 149, BROWSER_FAST, quick).await;
    let site = [leaf("/", &[]), leaf("/one", &[]), leaf("/two", &[])];
    show(&api, &site);
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let body = json!({
        "type": "crawl", "seeds": [Api::url("/"), Api::url("/one"), Api::url("/two")],
        "max_depth": 0, "defaults": { "level": 3 },
    });
    let reply = api.post(&token, "/v1/jobs", &body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["items"]["succeeded"], 3, "{done}");
    assert_eq!(entries_to(&api, "/two"), [Value::Null]);
    let kept: Value = sqlx::query_scalar("SELECT crawl FROM jobs WHERE id = $1::uuid")
        .bind(&id)
        .fetch_one(api.lab.store().pool())
        .await
        .unwrap();
    let places = kept["slots"].as_object().unwrap().values();
    let tabs: Vec<&Value> = places.map(|places| &places[0]["tab"]).collect();
    assert_eq!(tabs, [&json!([0, 1, 2])], "{kept}");
    work.stop().await;
    api.shut_down().await;
}

/// F53: nor after a page that was tried and put off: the pages that are read
/// before its retry find its first attempt in the tab. So it is when another
/// worker takes the crawl up, whatever the one before wrote down of the tab.
#[tokio::test]
async fn nothing_is_gone_back_over_after_a_page_that_was_tried_and_put_off() {
    for handed_over in [false, true] {
        let mut api = Api::start_with(2, 149, BROWSER_FAST, |config| {
            quick(config);
            config.scheduler.visit_idle = HumanDuration::new(Duration::from_mins(10));
        })
        .await;
        let site = [
            leaf("/", &["/gone", "/two", "/three"]),
            leaf("/gone", &[]),
            leaf("/two", &[]),
            leaf("/three", &[]),
        ];
        show(&api, &site);
        fails_once(&api, &["/"]);
        let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
        let mut pacing = crawl_one_seat();
        pacing["custom"]["gap_ms"] = json!({ "dist": "uniform", "min": 3000, "max": 3000 });
        let body = json!({
            "type": "crawl", "seeds": [Api::url("/")], "max_depth": 1,
            "defaults": { "level": 3, "max_retries": 1, "pacing": pacing },
        });
        let reply = api.post(&token, "/v1/jobs", &body).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
        let id = reply.json()["id"].as_str().unwrap().to_owned();
        let mut work = api.work();
        if handed_over {
            let mut waiting = false;
            for _ in 0..800 {
                let items = api.job_items(&token, &id).await;
                // It may have waited for its turn before it was tried; the
                // next page is under way.
                waiting = entries_to(&api, "/gone").len() == 1
                    && paths(&items).contains(&"/two".to_owned())
                    && items
                        .iter()
                        .any(|item| path_of(item) == "/gone" && item["not_before"].is_string());
                if waiting {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(waiting, "the retry did not wait");
            work.stop().await;
            assert_eq!(entries_to(&api, "/two"), Vec::<Value>::new());
            // As a worker leaves it that went away while it read a page.
            let held: i64 = sqlx::query_scalar(
                "UPDATE jobs SET crawl = jsonb_set(crawl, '{slots}', (SELECT jsonb_object_agg(site, \
                 jsonb_build_array((places->0) || '{\"tab\": [0]}')) FROM \
                 jsonb_each(crawl->'slots') AS slots(site, places))) WHERE id = $1::uuid \
                 RETURNING (SELECT count(*) FROM jsonb_object_keys(crawl->'slots'))",
            )
            .bind(&id)
            .fetch_one(api.lab.store().pool())
            .await
            .unwrap();
            assert_eq!(held, 1);
            work = Background::worker_only(&api.restarted_state());
        }
        let paused = api
            .job_until(&token, &id, |job| job["state"] == "paused")
            .await;
        assert_eq!(paused["items"]["succeeded"], 3, "{paused}");

        let items = api.job_items(&token, &id).await;
        let request = |path: &str| {
            let item = items.iter().find(|item| path_of(item) == path).unwrap();
            item["request_id"].as_str().unwrap().to_owned()
        };
        let reader = personas_of(&api, &request("/gone")).await;
        assert_eq!(entries_to(&api, "/gone").len(), 1);
        // The worker that stopped had made up its mind about the first.
        for path in ["/two", "/three"] {
            let same_tab = personas_of(&api, &request(path)).await;
            assert_eq!(same_tab, reader, "the tab is another persona's");
            assert_eq!(
                entries_to(&api, path),
                [Value::Null],
                "{path}, handed over: {handed_over}"
            );
        }
        api.call(
            Method::POST,
            &format!("/v1/jobs/{id}/cancel"),
            Some(&token),
            None,
        )
        .await;
        api.job_until(&token, &id, ended).await;
        work.stop().await;
        api.shut_down().await;
    }
}

/// F53: nor when the page was put off while its worker stopped, which had
/// waited for the attempt under way. The next worker finds the record empty.
#[tokio::test]
async fn a_page_tried_while_its_worker_stops_leaves_no_record_of_the_tab() {
    let mut api = Api::start_with(2, 149, BROWSER_FAST, |config| {
        quick(config);
        config.scheduler.visit_idle = HumanDuration::new(Duration::from_mins(10));
    })
    .await;
    let site = [
        leaf("/", &["/gone", "/two"]),
        leaf("/gone", &[]),
        leaf("/two", &[]),
    ];
    show(&api, &site);
    fails_once(&api, &["/"]);
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let mut pacing = crawl_one_seat();
    pacing["custom"]["gap_ms"] = json!({ "dist": "uniform", "min": 3000, "max": 3000 });
    let body = json!({
        "type": "crawl", "seeds": [Api::url("/")], "max_depth": 1,
        "defaults": { "level": 3, "max_retries": 1, "pacing": pacing },
    });
    let reply = api.post(&token, "/v1/jobs", &body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();
    api.job_until(&token, &id, |job| {
        job["items"]["succeeded"].as_u64() >= Some(1)
    })
    .await;
    // The worker is told to stop while the browser is at the next page.
    let (under_way, begun) = tokio::sync::oneshot::channel();
    api.lab.chromium.with(|sidecar| {
        sidecar.on_flow = Some(OnFlow(Box::new(move || {
            let _ = under_way.send(());
            std::thread::sleep(Duration::from_secs(1));
        })));
    });
    begun.await.unwrap();
    work.stop().await;

    assert_eq!(entries_to(&api, "/gone").len(), 1);
    let kept: Value = sqlx::query_scalar("SELECT crawl FROM jobs WHERE id = $1::uuid")
        .bind(&id)
        .fetch_one(api.lab.store().pool())
        .await
        .unwrap();
    let slots: Vec<&Value> = kept["slots"]
        .as_object()
        .unwrap()
        .values()
        .flat_map(|places| places.as_array().unwrap())
        .collect();
    assert_eq!(slots.len(), 1, "{kept}");
    assert!(slots[0]["persona"].is_string(), "{kept}");
    assert_eq!(slots[0]["tab"], json!([]), "{kept}");
    api.shut_down().await;
}

/// QA round three's crawl-02: a link the site answers with no content
/// (204) ends its item `ok` with its status, by one request of the reader,
/// reached by its click; the tab still shows the page the link stands on:
/// the 204 is no entry of the reader's tab. (Its link is the last page,
/// clicked after going back from the page before it, so that the tab at the
/// end is the tab after the 204.)
#[tokio::test]
async fn a_link_answered_with_no_content_is_ok_with_its_status_and_the_tab_stays() {
    let mut api = Api::start_with(3, 149, BROWSER_FAST, quick).await;
    let site = vec![leaf("/", &["/before", "/nc204"]), leaf("/before", &[])];
    show(&api, &site);
    api.lab.chromium.with(|sidecar| {
        // The sidecar's report of a click answered with no content (its
        // parity tests pin it): aborted, the status, the click arrived.
        sidecar.pages.insert(
            Api::url("/nc204"),
            json!({
                "error": {
                    "code": "aborted",
                    "message": "the link was answered with no content (204): the tab stays on the page it showed",
                    "net_error": null,
                },
                // What an engine that read the tab would say: the page
                // before, its address and title (the review of #84).
                "final_url": Api::url("/"), "title": "/",
                "status": 204, "headers": [], "dom_html": "<html><body>the page before</body></html>",
                "raw_body": null, "links": null,
                "behavior": {
                    "seed": "5f1c0e9a7b3d2468", "profile_id": "3451761c17e3a615",
                    "entry": {
                        "outcome": "arrived", "from_url": Api::url("/"),
                        "referer": Api::url("/"), "backs": 1,
                    },
                    "dwell_ms": 0, "moves": 1, "positions": 10, "overshoots": 0, "clicks": 1,
                    "notches": 0, "keys": 0, "typos": 0, "wanders": 0, "patience_ms": null,
                    "scroll_reached": null, "scroll_ended_by": null,
                },
            }),
        );
    });
    let token = api.key(&[Scope::Jobs, Scope::Crawl, Scope::Fetch]).await;
    let body = json!({
        "type": "crawl", "seeds": [Api::url("/")], "max_depth": 1, "defaults": { "level": 3 },
    });
    let reply = api.post(&token, "/v1/jobs", &body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");

    let items = api.job_items(&token, &id).await;
    assert_eq!(paths(&items), ["/", "/before", "/nc204"]);
    let empty = items.iter().find(|item| path_of(item) == "/nc204").unwrap();
    assert_eq!(
        (&empty["state"], &empty["outcome"], &empty["error"]),
        (&json!("succeeded"), &json!("ok"), &Value::Null),
        "{empty}"
    );
    assert_eq!(empty["crawl"]["reached"], "back_click", "{empty}");
    let result = api
        .get(
            &token,
            &format!("/v1/results/{}", empty["request_id"].as_str().unwrap()),
        )
        .await
        .json();
    assert_eq!(result["outcome"], "ok", "{result}");
    assert_eq!(result["status"], 204, "{result}");
    assert_eq!(result["reason"], Value::Null, "{result}");
    assert_eq!(result["attempts"].as_array().unwrap().len(), 1, "{result}");
    // The answer's address, not the page the tab still shows: no landing
    // on the page before, and so no duplicate of it.
    assert_eq!(result["final_url"], Api::url("/nc204"), "{result}");
    assert_eq!(result["title"], Value::Null, "{result}");
    assert_eq!(empty["crawl"]["duplicate_of"], Value::Null, "{empty}");
    assert_eq!(done["crawl"]["duplicates"], 0, "{done}");
    let navigations = api.lab.chromium.with(|sidecar| sidecar.navigated.clone());
    let to_empty = navigations
        .iter()
        .filter(|asked| asked["url"] == Api::url("/nc204"))
        .count();
    assert_eq!(to_empty, 1, "{navigations:?}");
    let reader = personas_of(&api, items[0]["request_id"].as_str().unwrap()).await;
    assert_eq!(
        personas_of(&api, empty["request_id"].as_str().unwrap()).await,
        reader
    );
    // The reader went back to the page the link stands on and clicked: the
    // tab holds that page alone, not the 204 (positions: `/` 0, `/before`
    // 1, `/nc204` 2).
    let kept: Value = sqlx::query_scalar("SELECT crawl FROM jobs WHERE id = $1::uuid")
        .bind(&id)
        .fetch_one(api.lab.store().pool())
        .await
        .unwrap();
    let tabs: Vec<&Value> = kept["slots"]
        .as_object()
        .unwrap()
        .values()
        .flat_map(|slots| slots.as_array().unwrap())
        .map(|slot| &slot["tab"])
        .collect();
    assert_eq!(tabs, [&json!([0])], "{kept}");
    work.stop().await;
    api.shut_down().await;
}

/// The second review of #122: a crawl at level 0 asks for a sitemap from
/// the site's plain exit. That is its scout's proxy, taken from a session
/// when nobody else is left, or the pool's own plain exit, for which
/// nobody needs to be a scout.
#[tokio::test]
async fn a_level_0_crawl_reads_the_sitemap_whoever_holds_sessions() {
    for own_exit in [false, true] {
        let mut api = Api::start_with(3, 149, BROWSER_FAST, quick).await;
        serve(&api, &[leaf("/", &[]), leaf("/only", &[])], Duration::ZERO).await;
        let map = format!(
            "<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\
             <url><loc>{}</loc></url></urlset>",
            Api::url("/only")
        );
        Mock::given(method("GET"))
            .and(path("/sitemap.xml"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(map, "application/xml"))
            .mount(&api.lab.site)
            .await;
        let exit = TestProxy::start().await;
        if own_exit {
            exit.route(&format!("{SITE}:80"), *api.lab.site.address());
            let provider_ref = api.lab.provider.add("", &exit);
            api.lab.pool.reconcile().await.unwrap();
            let live = api.lab.pool.live().await.unwrap();
            let row = live
                .iter()
                .find(|proxy| proxy.provider_ref == provider_ref)
                .unwrap();
            api.lab.probe_ok(row.id, 77).await;
        }
        let token = api.key(&[Scope::Jobs, Scope::Crawl, Scope::Sessions]).await;
        for _ in 0..3 {
            let session = json!({ "domain": "kage.test" });
            let opened = api.post(&token, "/v1/sessions", &session).await;
            assert_eq!(opened.status, StatusCode::CREATED, "{:?}", opened.json());
        }
        let body = json!({
            "type": "crawl", "seeds": [Api::url("/")], "use_sitemaps": true, "max_depth": 0,
            "defaults": { "level": 0 },
        });
        let reply = api.post(&token, "/v1/jobs", &body).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
        let id = reply.json()["id"].as_str().unwrap().to_owned();
        let work = api.work();
        let done = api.job_until(&token, &id, ended).await;
        assert_eq!(
            done["crawl"]["sitemaps"],
            json!([{ "site": "kage.test", "url": Api::url("/sitemap.xml"), "state": "read", "urls": 1 }]),
            "own exit: {own_exit}"
        );
        assert_eq!(
            count(&api, "site_scouts").await,
            i64::from(!own_exit),
            "own exit: {own_exit}"
        );
        assert_eq!(!exit.plain().is_empty(), own_exit);
        work.stop().await;
        api.shut_down().await;
    }
}

/// F567: a sitemap with two `Content-Type` lines is read by the last, so that
/// an address it names in a legacy encoding is the one it names.
#[tokio::test]
async fn a_sitemap_of_two_content_types_is_read_by_the_last() {
    let mut api = Api::start_with(3, 149, FAST, quick).await;
    serve(&api, &[leaf("/", &[])], Duration::ZERO).await;
    // The bytes of a Russian word in KOI8-R; in windows-1251 they are
    // another.
    let mut map =
        b"<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\"><url><loc>".to_vec();
    map.extend_from_slice(Api::url("/").as_bytes());
    map.extend_from_slice(b"\xf0\xd2\xc9</loc></url></urlset>");
    Mock::given(method("GET"))
        .and(path("/sitemap.xml"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_bytes(map)
                .append_header("content-type", "text/xml; charset=windows-1251")
                .append_header("content-type", "application/xml; charset=koi8-r"),
        )
        .mount(&api.lab.site)
        .await;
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
    let mut asked = asked(&api).await;
    asked.sort();
    assert_eq!(
        asked,
        ["/", "/%D0%9F%D1%80%D0%B8", "/sitemap.xml"],
        "{done}"
    );
    work.stop().await;
    api.shut_down().await;
}

/// What the lab's site was asked for: the host and path, the
/// `X-Api-Key` and the `X-Requested-With` of each request.
async fn asked_with(api: &Api) -> BTreeSet<(String, Option<String>, Option<String>)> {
    let said = |request: &wiremock::Request, name: &str| {
        request
            .headers
            .get(name)
            .map(|value| value.to_str().unwrap().to_owned())
    };
    api.lab
        .site
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|request| {
            let at = said(request, "host").unwrap() + request.url.path();
            (
                at,
                said(request, "x-api-key"),
                said(request, "x-requested-with"),
            )
        })
        .collect()
}

/// The `User-Agent` and the `Referer` the lab's site was asked with at a host
/// and path.
async fn came_with(api: &Api, at: &str) -> (Option<String>, Option<String>) {
    let requests = api.lab.site.received_requests().await.unwrap();
    let said = |request: &wiremock::Request, name: &str| {
        request
            .headers
            .get(name)
            .map(|value| value.to_str().unwrap().to_owned())
    };
    let request = requests
        .iter()
        .find(|request| said(request, "host").unwrap() + request.url.path() == at)
        .unwrap();
    (said(request, "user-agent"), said(request, "referer"))
}

/// Every address of the test's site and its neighbours leads to the lab's
/// one server.
fn neighbours(api: &Api) {
    for proxy in &api.lab.proxies {
        for authority in ["shop.kage.test:8080", "maps.kage.test:80", "far.example:80"] {
            proxy.route(authority, *api.lab.site.address());
        }
    }
}

/// F306: the headers of a crawl's defaults go to the origins of its seeds.
/// Another port, another host and another site that a link or a sitemap
/// names get only what is known to carry no credential, and what the crawl
/// asks for by itself (a sitemap) has none of them. F307: at
/// level 0 the caller's `User-Agent` goes everywhere and its `Referer` only
/// home; at level 1 the `Referer` goes on, shortened as a browser does it.
#[tokio::test]
async fn a_crawls_headers_stay_with_the_origins_of_its_seeds() {
    for level in [0, 1] {
        let mut api = Api::start_with(3, 149, FAST, quick).await;
        neighbours(&api);
        let site = [
            leaf(
                "/",
                &[
                    "/a",
                    "http://shop.kage.test:8080/port",
                    "http://maps.kage.test/host",
                    "http://far.example/site",
                ],
            ),
            leaf("/a", &[]),
            leaf("/port", &[]),
            leaf("/host", &[]),
            leaf("/site", &[]),
            leaf("/listed", &[]),
        ];
        serve(&api, &site, Duration::ZERO).await;
        let map = "<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\
                   <url><loc>http://maps.kage.test/listed</loc></url></urlset>";
        Mock::given(method("GET"))
            .and(path("/sitemap.xml"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(map, "application/xml"))
            .mount(&api.lab.site)
            .await;
        let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
        let mut headers = json!({
            "X-Api-Key": "k-1", "X-Requested-With": "kage-test",
            "Referer": "http://shop.kage.test/list?q=1",
        });
        if level == 0 {
            headers["User-Agent"] = json!("my-tool/3.1");
        }
        let body = json!({
            "type": "crawl", "seeds": [Api::url("/")], "same_site_only": false,
            // A level above 0 has a browser read the sitemap: at 0 the plain
            // client does, and the site sees with what.
            "use_sitemaps": level == 0,
            "defaults": { "level": level, "headers": headers },
        });
        let reply = api.post(&token, "/v1/jobs", &body).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
        let id = reply.json()["id"].as_str().unwrap().to_owned();
        let work = api.work();
        let done = api.job_until(&token, &id, ended).await;
        assert_eq!(done["state"], "succeeded", "{done}");

        let asked = asked_with(&api).await;
        let with = |at: &str| {
            let found: Vec<_> = asked.iter().filter(|(asked, ..)| asked == at).collect();
            assert_eq!(found.len(), 1, "{at}: {asked:?}");
            (found[0].1.as_deref(), found[0].2.as_deref())
        };
        for own in ["shop.kage.test/", "shop.kage.test/a"] {
            assert_eq!(
                with(own),
                (Some("k-1"), Some("kage-test")),
                "{level}: {own}"
            );
            let (_, referer) = came_with(&api, own).await;
            assert_eq!(
                referer.as_deref(),
                Some("http://shop.kage.test/list?q=1"),
                "{level}: {own}"
            );
        }
        let mut others = vec![
            "shop.kage.test:8080/port",
            "maps.kage.test/host",
            "far.example/site",
        ];
        if level == 0 {
            others.push("maps.kage.test/listed");
            assert_eq!(with("shop.kage.test/sitemap.xml"), (None, None));
        }
        for other in others {
            assert_eq!(with(other), (None, Some("kage-test")), "{level}: {other}");
            let (agent, referer) = came_with(&api, other).await;
            if level == 0 {
                assert_eq!(agent.as_deref(), Some("my-tool/3.1"), "{other}");
                assert_eq!(referer, None, "{other}");
            } else {
                assert_eq!(
                    referer.as_deref(),
                    Some("http://shop.kage.test/"),
                    "{other}"
                );
            }
        }
        work.stop().await;
        api.shut_down().await;
    }
}

/// F416: the write of a sitemap that was read is cut, and no other comes
/// after it. The sitemap is not asked for again when the crawl goes on.
#[tokio::test]
async fn a_sitemap_whose_write_was_cut_is_asked_for_once() {
    let mut api = Api::start_with(3, 149, FAST, quick).await;
    serve(
        &api,
        &[leaf("/", &[]), leaf("/listed", &[])],
        Duration::ZERO,
    )
    .await;
    let map = format!(
        "<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\
         <url><loc>{}</loc></url></urlset>",
        Api::url("/listed")
    );
    Mock::given(method("GET"))
        .and(path("/sitemap.xml"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(map, "application/xml"))
        .mount(&api.lab.site)
        .await;
    let pool = api.lab.store().pool().clone();
    for statement in [
        "CREATE SEQUENCE refused",
        "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN
             IF nextval('refused') = 1 THEN
                 RAISE EXCEPTION 'refused' USING ERRCODE = '40001';
             END IF;
             RETURN NEW;
         END $$",
        "CREATE TRIGGER refuse BEFORE UPDATE OF crawl ON jobs FOR EACH ROW
         WHEN (NEW.crawl->'progress'->'sitemaps' @> '[{\"state\": \"read\"}]')
         EXECUTE FUNCTION refuse()",
    ] {
        sqlx::raw_sql(statement).execute(&pool).await.unwrap();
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
    let given_back = |job: &Value| ended(job) || job["paused"]["reason"] == "error";
    let cut = api.job_until(&token, &id, given_back).await;
    assert_eq!(cut["state"], "paused", "{cut}");
    sqlx::query("UPDATE jobs SET paused_until = now() - interval '1 second'")
        .execute(&pool)
        .await
        .unwrap();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    let mut asked = asked(&api).await;
    asked.sort();
    assert_eq!(asked, ["/", "/listed", "/sitemap.xml"], "{done}");
    work.stop().await;
    api.shut_down().await;
}

/// Serves a sitemap that names `/listed`, the first time after `delay`.
async fn list_one(api: &Api, delay: Duration) {
    let map = format!(
        "<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\
         <url><loc>{}</loc></url></urlset>",
        Api::url("/listed")
    );
    let answer = ResponseTemplate::new(200).set_body_raw(map, "application/xml");
    Mock::given(method("GET"))
        .and(path("/sitemap.xml"))
        .respond_with(answer.clone().set_delay(delay))
        .up_to_n_times(1)
        .mount(&api.lab.site)
        .await;
    Mock::given(method("GET"))
        .and(path("/sitemap.xml"))
        .respond_with(answer)
        .mount(&api.lab.site)
        .await;
}

/// How many requests of a key are stored: what its day is counted from.
async fn requests_of(api: &Api, key: ApiKeyId) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM requests WHERE api_key_id = $1")
        .bind(key.as_uuid())
        .fetch_one(api.lab.store().pool())
        .await
        .unwrap()
}

/// F468: a sitemap that has to wait is one page of the key's day and one
/// request, however often it is tried.
#[tokio::test]
async fn a_sitemap_that_waits_is_counted_once() {
    let mut api = Api::start_with(3, 149, FAST, quick).await;
    let site = [leaf("/", &[]), leaf("/listed", &[])];
    serve(&api, &site, Duration::ZERO).await;
    list_one(&api, Duration::ZERO).await;
    let rules = BreakerRules {
        threshold: 1,
        pause: Duration::from_hours(1),
        max_pause: Duration::from_hours(6),
        trial_timeout: Duration::from_mins(10),
    };
    let backend = &api.lab.backend;
    let change = backend.breaker_block(SITE, &rules, Timestamp::now());
    change.await.unwrap();
    // As many pages a day as the crawl reads: the sitemap, "/" and "/listed".
    let limits = KeyLimits {
        daily_page_budget: Some(3),
        ..common::ROOMY
    };
    let (key, token) = api.key_with(&[Scope::Jobs, Scope::Crawl], limits).await;
    common::clear_of_midnight().await;
    let body = json!({
        "type": "crawl", "seeds": [Api::url("/")], "use_sitemaps": true,
        "defaults": { "level": 0 },
    });
    let reply = api.post(&token, "/v1/jobs", &body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let pool = api.lab.store().pool().clone();
    // It is tried four times while the site is paused, each time by a runner
    // that has only what the last one stored.
    let work = api.work();
    let waits = |job: &Value| {
        let until = job["paused"]["until"].as_str();
        until.is_some_and(|until| until.parse::<Timestamp>().unwrap() > Timestamp::now())
    };
    for turn in 1..=4 {
        let paused = api
            .job_until(&token, &id, |job| waits(job) || ended(job))
            .await;
        assert_eq!(paused["paused"]["reason"], "domain_paused", "{paused}");
        assert_eq!(requests_of(&api, key).await, 1, "try {turn}");
        if turn == 4 {
            let over = sqlx::query("DELETE FROM domain_breakers");
            over.execute(&pool).await.unwrap();
        }
        sqlx::query(
            "UPDATE jobs SET paused_until = now() - interval '1 second' WHERE id = $1::uuid",
        )
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    }
    let done = api
        .job_until(&token, &id, |job| waits(job) || ended(job))
        .await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(done["crawl"]["sitemaps"][0]["state"], "read", "{done}");
    assert_eq!(requests_of(&api, key).await, 3);
    let mut asked = asked(&api).await;
    asked.sort();
    assert_eq!(asked, ["/", "/listed", "/sitemap.xml"], "{done}");
    work.stop().await;
    api.shut_down().await;
}

/// F491: a sitemap that waits has a request, which ends where nobody asks for
/// the file any more: its name is refused by then, or the crawl is cancelled.
#[tokio::test]
async fn the_request_of_a_sitemap_that_waited_ends_with_it() {
    for (how, reason) in [("refused", "ssrf_denied"), ("cancelled", "cancelled")] {
        let mut api = Api::start_with(3, 149, FAST, |config| {
            quick(config);
            config.security.resolve_on_host = true;
        })
        .await;
        let rules = BreakerRules {
            threshold: 1,
            pause: Duration::from_hours(1),
            max_pause: Duration::from_hours(6),
            trial_timeout: Duration::from_mins(10),
        };
        let blocked = api
            .lab
            .backend
            .breaker_block(SITE, &rules, Timestamp::now());
        blocked.await.unwrap();
        let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
        let body = json!({
            "type": "crawl", "seeds": [Api::url("/")], "use_sitemaps": true,
            "defaults": { "level": 0 },
        });
        let reply = api.post(&token, "/v1/jobs", &body).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
        let id = reply.json()["id"].as_str().unwrap().to_owned();
        let work = api.work();
        let waits = |job: &Value| job["paused"]["reason"] == "domain_paused" || ended(job);
        let paused = api.job_until(&token, &id, waits).await;
        assert_eq!(paused["state"], "paused", "{how}: {paused}");
        let pool = api.lab.store().pool().clone();
        let open = "SELECT count(*) FROM requests WHERE finished_at IS NULL";
        let before: i64 = sqlx::query_scalar(open).fetch_one(&pool).await.unwrap();
        assert_eq!(before, 1, "{how}");
        if how == "refused" {
            api.lab.names.moved.lock().unwrap().push(SITE.to_owned());
            sqlx::query("UPDATE jobs SET paused_until = now() - interval '1 second'")
                .execute(&pool)
                .await
                .unwrap();
        } else {
            let cancel = format!("/v1/jobs/{id}/cancel");
            let reply = api.post(&token, &cancel, &json!({})).await;
            assert_eq!(reply.json()["cancel_requested"], true);
        }
        let done = api.job_until(&token, &id, ended).await;
        let after: i64 = sqlx::query_scalar(open).fetch_one(&pool).await.unwrap();
        assert_eq!(after, 0, "{how}: a request nobody attempts is open: {done}");
        let said: Vec<Option<String>> = sqlx::query_scalar("SELECT reason FROM results")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(said, [Some(reason.to_owned())], "{how}: {done}");
        assert_eq!(asked(&api).await, [""; 0], "{how}");
        work.stop().await;
        api.shut_down().await;
    }
}

/// Every request of a crawl's sitemap, the oldest first: whether it is open,
/// how many attempts it has, and what its result says.
async fn sitemap_requests(api: &Api) -> Vec<(bool, i64, Option<String>, Option<String>)> {
    sqlx::query_as(
        "SELECT requests.finished_at IS NULL,
                (SELECT count(*) FROM attempts WHERE attempts.request_id = requests.id),
                results.outcome, results.reason
         FROM requests LEFT JOIN results ON results.request_id = requests.id
         WHERE requests.spec @> '{\"sitemap\": true}'
         ORDER BY requests.created_at, requests.id",
    )
    .fetch_all(api.lab.store().pool())
    .await
    .unwrap()
}

/// A crawl of a site whose sitemap is being read, the server that reads it,
/// which cuts it when it stops, and the key that asked for it.
async fn at_its_sitemap() -> (Api, Background, ApiKeyId, String, String) {
    let api = Api::start_with(3, 149, FAST, |config| {
        quick(config);
        config.jobs.wind_down = HumanDuration::new(Duration::ZERO);
    })
    .await;
    let site = [leaf("/", &[]), leaf("/listed", &[])];
    serve(&api, &site, Duration::ZERO).await;
    list_one(&api, Duration::from_mins(1)).await;
    let scopes = [Scope::Jobs, Scope::Crawl];
    let (key, token) = api.key_with(&scopes, common::ROOMY).await;
    let body = json!({
        "type": "crawl", "seeds": [Api::url("/")], "use_sitemaps": true,
        "defaults": { "level": 0 },
    });
    let reply = api.post(&token, "/v1/jobs", &body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();
    for _ in 0..600 {
        if !asked(&api).await.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(asked(&api).await, ["/sitemap.xml"]);
    (api, work, key, token, id)
}

/// The same once its server has stopped.
async fn cut_at_its_sitemap() -> (Api, ApiKeyId, String, String) {
    let (api, work, key, token, id) = at_its_sitemap().await;
    work.stop().await;
    // The attempt that was cut is on the record, and its request is open.
    assert_eq!(sitemap_requests(&api).await, [(true, 1, None, None)]);
    (api, key, token, id)
}

/// F504: the server stops while a renewal of the crawl's lease is with the
/// database. It does not ask again itself for the sitemap it cut.
#[tokio::test]
async fn a_server_that_stops_does_not_ask_again_for_the_sitemap_it_cut() {
    let (mut api, work, ..) = at_its_sitemap().await;
    api.hold_renewals().await;
    work.stop().await;
    assert_eq!(sitemap_requests(&api).await, [(true, 1, None, None)]);
    assert_eq!(asked(&api).await, ["/sitemap.xml"]);
    api.shut_down().await;
}

/// F468: a sitemap whose fetch was cut with its server is asked for anew: the
/// request that was cut has no attempt left and would end without the file.
/// F492: that request ends, with the one attempt it had.
#[tokio::test]
async fn a_sitemap_whose_fetch_was_cut_is_asked_for_again() {
    let (mut api, key, token, id) = cut_at_its_sitemap().await;
    let work = api.work();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(done["crawl"]["sitemaps"][0]["state"], "read", "{done}");
    // Two visits to the file, two pages of the day.
    assert_eq!(requests_of(&api, key).await, 4);
    let said = |outcome: &str| Some(outcome.to_owned());
    assert_eq!(
        sitemap_requests(&api).await,
        [
            (false, 1, said("provider_error"), said("interrupted")),
            (false, 1, said("ok"), None),
        ],
        "{done}"
    );
    let mut asked = asked(&api).await;
    asked.sort();
    let expected = ["/", "/listed", "/sitemap.xml", "/sitemap.xml"];
    assert_eq!(asked, expected, "{done}");
    work.stop().await;
    api.shut_down().await;
}

/// F492: where the request that was cut cannot be ended for the moment, the
/// site is not asked for the file yet: nobody would end that request later.
#[tokio::test]
async fn a_sitemap_is_not_asked_for_again_before_its_cut_request_ended() {
    let (mut api, key, token, id) = cut_at_its_sitemap().await;
    let pool = api.lab.store().pool().clone();
    for statement in [
        "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN RAISE EXCEPTION 'refused' USING ERRCODE = '40001'; END $$",
        "CREATE TRIGGER refuse BEFORE INSERT ON results FOR EACH ROW EXECUTE FUNCTION refuse()",
    ] {
        sqlx::raw_sql(statement).execute(&pool).await.unwrap();
    }
    let work = api.work();
    let waits = |job: &Value| ended(job) || job["paused"]["reason"] == "store";
    let paused = api.job_until(&token, &id, waits).await;
    assert_eq!(paused["state"], "paused", "{paused}");
    assert_eq!(asked(&api).await, ["/sitemap.xml"], "{paused}");
    assert_eq!(sitemap_requests(&api).await, [(true, 1, None, None)]);
    sqlx::raw_sql("DROP TRIGGER refuse ON results")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE jobs SET paused_until = now() - interval '1 second'")
        .execute(&pool)
        .await
        .unwrap();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(done["crawl"]["sitemaps"][0]["state"], "read", "{done}");
    assert_eq!(requests_of(&api, key).await, 4);
    let requests = sitemap_requests(&api).await;
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert!(requests.iter().all(|(open, ..)| !open), "{requests:?}");
    work.stop().await;
    api.shut_down().await;
}

/// F494: the server is killed while it asks for a sitemap the first time. The
/// next one ends the request, and asks for the file anew, once; or, where the
/// crawl is over, ends it with what ended the crawl.
#[tokio::test]
async fn the_request_of_a_sitemap_whose_server_was_killed_ends() {
    for (left, reason) in [
        ("lost_leases = 1", "interrupted"),
        ("lost_leases = 5", "worker_lost"),
    ] {
        let mut api = Api::start_with(3, 149, FAST, quick).await;
        let site = [leaf("/", &[]), leaf("/listed", &[])];
        serve(&api, &site, Duration::ZERO).await;
        list_one(&api, Duration::from_mins(1)).await;
        let scopes = [Scope::Jobs, Scope::Crawl];
        let (key, token) = api.key_with(&scopes, common::ROOMY).await;
        let body = json!({
            "type": "crawl", "seeds": [Api::url("/")], "use_sitemaps": true,
            "defaults": { "level": 0 },
        });
        let reply = api.post(&token, "/v1/jobs", &body).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
        let id = reply.json()["id"].as_str().unwrap().to_owned();
        let work = api.work();
        for _ in 0..600 {
            if !asked(&api).await.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(asked(&api).await, ["/sitemap.xml"]);
        work.kill().await;
        assert_eq!(sitemap_requests(&api).await, [(true, 0, None, None)]);
        let over = format!("UPDATE jobs SET {left}, lease_until = now() - interval '1 hour'");
        sqlx::query(sqlx::AssertSqlSafe(over))
            .execute(api.lab.store().pool())
            .await
            .unwrap();
        let work = api.work();
        let done = api.job_until(&token, &id, ended).await;
        let said = |outcome: &str| Some(outcome.to_owned());
        let cut = (false, 0, said("provider_error"), said(reason));
        let mut asked = asked(&api).await;
        asked.sort();
        if reason == "worker_lost" {
            assert_eq!(done["error"], reason, "{done}");
            assert_eq!(sitemap_requests(&api).await, [cut], "{done}");
            assert_eq!(done["crawl"]["sitemaps"][0]["state"], "not_read", "{done}");
            assert_eq!(asked, ["/sitemap.xml"], "{done}");
        } else {
            assert_eq!(done["state"], "succeeded", "{done}");
            assert_eq!(done["crawl"]["sitemaps"][0]["state"], "read", "{done}");
            let read = (false, 1, said("ok"), None);
            assert_eq!(sitemap_requests(&api).await, [cut, read], "{done}");
            // Two visits to the file, two pages of the day.
            assert_eq!(requests_of(&api, key).await, 4);
            let expected = ["/", "/listed", "/sitemap.xml", "/sitemap.xml"];
            assert_eq!(asked, expected, "{done}");
        }
        work.stop().await;
        api.shut_down().await;
    }
}

/// A crawl whose sitemap was put off, and that may go on now: its first claim
/// found the site paused. The file's first answer takes `delay`.
async fn put_off_at_its_sitemap(delay: Duration) -> (Api, Background, ApiKeyId, String, String) {
    let api = Api::start_with(3, 149, FAST, quick).await;
    let site = [leaf("/", &[]), leaf("/listed", &[])];
    serve(&api, &site, Duration::ZERO).await;
    list_one(&api, delay).await;
    let rules = BreakerRules {
        threshold: 1,
        pause: Duration::from_hours(1),
        max_pause: Duration::from_hours(6),
        trial_timeout: Duration::from_mins(10),
    };
    let blocked = api
        .lab
        .backend
        .breaker_block(SITE, &rules, Timestamp::now());
    blocked.await.unwrap();
    let scopes = [Scope::Jobs, Scope::Crawl];
    let (key, token) = api.key_with(&scopes, common::ROOMY).await;
    let body = json!({
        "type": "crawl", "seeds": [Api::url("/")], "use_sitemaps": true,
        "defaults": { "level": 0 },
    });
    let reply = api.post(&token, "/v1/jobs", &body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();
    let waits = |job: &Value| job["paused"]["reason"] == "domain_paused" || ended(job);
    let paused = api.job_until(&token, &id, waits).await;
    assert_eq!(paused["state"], "paused", "{paused}");
    sqlx::raw_sql("DELETE FROM domain_breakers")
        .execute(api.lab.store().pool())
        .await
        .unwrap();
    (api, work, key, token, id)
}

/// F500: the server is killed while it asks for a sitemap that had been put
/// off before. The site may have been asked, so the file is asked for anew with
/// a request that counts, as one that is asked for the first time is.
#[tokio::test]
async fn a_sitemap_that_was_put_off_and_then_cut_by_a_kill_counts_twice() {
    let (mut api, work, key, token, id) = put_off_at_its_sitemap(Duration::from_mins(1)).await;
    let pool = api.lab.store().pool().clone();
    let again = "UPDATE jobs SET paused_until = now() - interval '1 second'";
    sqlx::raw_sql(again).execute(&pool).await.unwrap();
    for _ in 0..600 {
        if !asked(&api).await.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(asked(&api).await, ["/sitemap.xml"]);
    work.kill().await;
    // The request it was put off with asked the site.
    assert_eq!(sitemap_requests(&api).await, [(true, 0, None, None)]);
    let over = "UPDATE jobs SET lease_until = now() - interval '1 hour'";
    sqlx::raw_sql(over).execute(&pool).await.unwrap();
    let work = api.work();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    let said = |word: &str| Some(word.to_owned());
    let cut = (false, 0, said("provider_error"), said("interrupted"));
    let read = (false, 1, said("ok"), None);
    assert_eq!(sitemap_requests(&api).await, [cut, read], "{done}");
    assert_eq!(requests_of(&api, key).await, 4);
    let mut asked = asked(&api).await;
    asked.sort();
    let expected = ["/", "/listed", "/sitemap.xml", "/sitemap.xml"];
    assert_eq!(asked, expected, "{done}");
    work.stop().await;
    api.shut_down().await;
}

/// F500: the write that says a sitemap is being asked for is refused, so that
/// its site is not asked. The request it was put off with goes on.
#[tokio::test]
async fn a_sitemap_that_was_put_off_and_never_asked_for_counts_once() {
    let (mut api, work, key, token, id) = put_off_at_its_sitemap(Duration::ZERO).await;
    let pool = api.lab.store().pool().clone();
    let again = "UPDATE jobs SET paused_until = now() - interval '1 second'";
    // A sequence keeps its count where the write is undone.
    for statement in [
        "CREATE SEQUENCE refused",
        "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN
             IF nextval('refused') = 1 THEN
                 RAISE EXCEPTION 'refused' USING ERRCODE = '40001';
             END IF;
             RETURN NEW;
         END $$",
        "CREATE TRIGGER refuse BEFORE UPDATE OF crawl ON jobs FOR EACH ROW
         WHEN (NEW.crawl ? 'asking') EXECUTE FUNCTION refuse()",
        again,
    ] {
        sqlx::raw_sql(statement).execute(&pool).await.unwrap();
    }
    let given_back = |job: &Value| ended(job) || job["paused"]["reason"] == "error";
    let cut = api.job_until(&token, &id, given_back).await;
    assert_eq!(cut["state"], "paused", "{cut}");
    assert_eq!(asked(&api).await, [""; 0], "{cut}");
    sqlx::raw_sql(again).execute(&pool).await.unwrap();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    let read = (false, 1, Some("ok".to_owned()), None);
    assert_eq!(sitemap_requests(&api).await, [read], "{done}");
    assert_eq!(requests_of(&api, key).await, 3);
    let mut asked = asked(&api).await;
    asked.sort();
    assert_eq!(asked, ["/", "/listed", "/sitemap.xml"], "{done}");
    work.stop().await;
    api.shut_down().await;
}

/// F497: a worker stalls once it has written down which request it asks for a
/// sitemap with, and another takes the crawl meanwhile. The first one begins
/// no request and does not ask the site.
#[tokio::test]
async fn a_worker_that_lost_the_crawl_asks_for_no_sitemap() {
    let mut api = Api::start_with(3, 149, FAST, quick).await;
    let site = [leaf("/", &[]), leaf("/listed", &[])];
    serve(&api, &site, Duration::ZERO).await;
    list_one(&api, Duration::ZERO).await;
    let pool = api.lab.store().pool().clone();
    // The crawl is another's as soon as the request is written down, and stays
    // it until the test takes it away.
    let trigger = "CREATE FUNCTION taken() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN
             NEW.worker := gen_random_uuid();
             NEW.lease_until := now() + interval '1 hour';
             RETURN NEW;
         END $$;
         CREATE TRIGGER taken BEFORE UPDATE OF crawl ON jobs FOR EACH ROW
         WHEN (NEW.crawl ? 'asking') EXECUTE FUNCTION taken()";
    sqlx::raw_sql(trigger).execute(&pool).await.unwrap();
    let scopes = [Scope::Jobs, Scope::Crawl];
    let (key, token) = api.key_with(&scopes, common::ROOMY).await;
    let body = json!({
        "type": "crawl", "seeds": [Api::url("/")], "use_sitemaps": true,
        "defaults": { "level": 0 },
    });
    let reply = api.post(&token, "/v1/jobs", &body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();
    let mut asking = false;
    for _ in 0..600 {
        asking = sqlx::query_scalar("SELECT coalesce(crawl ? 'asking', false) FROM jobs")
            .fetch_one(&pool)
            .await
            .unwrap();
        if asking {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(asking, "no sitemap was asked for");
    // The one that has it now goes away, and the crawl is claimed anew.
    let gone = "DROP TRIGGER taken ON jobs;
         UPDATE jobs SET lease_until = now() - interval '1 hour'";
    sqlx::raw_sql(gone).execute(&pool).await.unwrap();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(done["crawl"]["sitemaps"][0]["state"], "read", "{done}");
    let read = (false, 1, Some("ok".to_owned()), None);
    assert_eq!(sitemap_requests(&api).await, [read], "{done}");
    assert_eq!(requests_of(&api, key).await, 3);
    let mut asked = asked(&api).await;
    asked.sort();
    assert_eq!(asked, ["/", "/listed", "/sitemap.xml"], "{done}");
    work.stop().await;
    api.shut_down().await;
}

/// F494: where the database is away as the request of a sitemap that nobody
/// asks for any more is to end, the crawl's next claim ends it.
#[tokio::test]
async fn a_sitemaps_request_that_could_not_be_ended_ends_at_the_next_claim() {
    let mut api = Api::start_with(3, 149, FAST, |config| {
        quick(config);
        config.security.resolve_on_host = true;
    })
    .await;
    let rules = BreakerRules {
        threshold: 1,
        pause: Duration::from_hours(1),
        max_pause: Duration::from_hours(6),
        trial_timeout: Duration::from_mins(10),
    };
    let blocked = api
        .lab
        .backend
        .breaker_block(SITE, &rules, Timestamp::now());
    blocked.await.unwrap();
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let body = json!({
        "type": "crawl", "seeds": [Api::url("/")], "use_sitemaps": true,
        "defaults": { "level": 0 },
    });
    let reply = api.post(&token, "/v1/jobs", &body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();
    let waits = |job: &Value| job["paused"]["reason"] == "domain_paused" || ended(job);
    let paused = api.job_until(&token, &id, waits).await;
    assert_eq!(paused["state"], "paused", "{paused}");
    // The file's address is refused from now on, and no result is written.
    api.lab.names.moved.lock().unwrap().push(SITE.to_owned());
    let pool = api.lab.store().pool().clone();
    let again = "UPDATE jobs SET paused_until = now() - interval '1 second'";
    for statement in [
        "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN RAISE EXCEPTION 'refused' USING ERRCODE = '40001'; END $$",
        "CREATE TRIGGER refuse BEFORE INSERT ON results FOR EACH ROW EXECUTE FUNCTION refuse()",
        again,
    ] {
        sqlx::raw_sql(statement).execute(&pool).await.unwrap();
    }
    let given_back = |job: &Value| ended(job) || job["paused"]["reason"] == "error";
    let cut = api.job_until(&token, &id, given_back).await;
    assert_eq!(cut["state"], "paused", "{cut}");
    assert_eq!(cut["crawl"]["sitemaps"][0]["state"], "failed", "{cut}");
    assert_eq!(sitemap_requests(&api).await, [(true, 0, None, None)]);
    for statement in ["DROP TRIGGER refuse ON results", again] {
        sqlx::raw_sql(statement).execute(&pool).await.unwrap();
    }
    let done = api.job_until(&token, &id, ended).await;
    let said = |word: &str| Some(word.to_owned());
    let over = (false, 0, said("provider_error"), said("interrupted"));
    assert_eq!(sitemap_requests(&api).await, [over], "{done}");
    assert_eq!(asked(&api).await, [""; 0], "{done}");
    work.stop().await;
    api.shut_down().await;
}

/// F494, F499, F502: a crawl that is ended as a whole while a sitemap of it
/// waits ends the file's request with its own reason, asks for nothing, does
/// not show the file as waiting, and says that it failed.
#[tokio::test]
async fn a_crawl_that_is_ended_as_a_whole_ends_its_sitemaps_request() {
    for (how, change) in [
        ("disabled", "UPDATE api_keys SET disabled_at = now()"),
        ("lost", "UPDATE jobs SET lost_leases = 5"),
        (
            "unreadable",
            "UPDATE jobs SET spec = jsonb_set(spec, '{seeds}', '[]')",
        ),
    ] {
        let mut api = Api::start_with(3, 149, FAST, quick).await;
        let rules = BreakerRules {
            threshold: 1,
            pause: Duration::from_hours(1),
            max_pause: Duration::from_hours(6),
            trial_timeout: Duration::from_mins(10),
        };
        let blocked = api
            .lab
            .backend
            .breaker_block(SITE, &rules, Timestamp::now());
        blocked.await.unwrap();
        let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
        let body = json!({
            "type": "crawl", "seeds": [Api::url("/")], "use_sitemaps": true,
            "defaults": { "level": 0 },
        });
        let reply = api.post(&token, "/v1/jobs", &body).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
        let id = reply.json()["id"].as_str().unwrap().to_owned();
        let work = api.work();
        let waits = |job: &Value| job["paused"]["reason"] == "domain_paused" || ended(job);
        let paused = api.job_until(&token, &id, waits).await;
        assert_eq!(paused["state"], "paused", "{how}: {paused}");
        assert_eq!(sitemap_requests(&api).await, [(true, 0, None, None)]);
        let pool = api.lab.store().pool().clone();
        let again = "UPDATE jobs SET paused_until = now() - interval '1 second'";
        for change in [change, again] {
            sqlx::query(change).execute(&pool).await.unwrap();
        }
        // Not through the API: its key may be disabled.
        let mut error: Option<String> = None;
        for _ in 0..600 {
            error = sqlx::query_scalar("SELECT error FROM jobs WHERE finished_at IS NOT NULL")
                .fetch_optional(&pool)
                .await
                .unwrap()
                .flatten();
            if error.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(error.is_some(), "{how}: the crawl did not end as a whole");
        let ended = (false, 0, Some("provider_error".to_owned()), error);
        assert_eq!(sitemap_requests(&api).await, [ended], "{how}");
        let shown: Option<String> =
            sqlx::query_scalar("SELECT crawl #>> '{progress,sitemaps,0,state}' FROM jobs")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(shown.as_deref(), Some("not_read"), "{how}");
        let shown: Option<String> =
            sqlx::query_scalar("SELECT crawl #>> '{progress,ended}' FROM jobs")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(shown.as_deref(), Some("failed"), "{how}");
        assert_eq!(asked(&api).await, [""; 0], "{how}");
        work.stop().await;
        api.shut_down().await;
    }
}

/// F492: a sitemap was read by way of another site and its result could not be
/// written. Its request ends before the next one, and its scout is counted as
/// no reader of that other site.
#[tokio::test]
async fn a_scouts_request_that_ends_later_makes_it_no_reader() {
    let mut api = Api::start_with(3, 149, BROWSER_FAST, quick).await;
    show(&api, &[leaf("/", &[])]);
    let elsewhere = "http://elsewhere.test/map.xml";
    api.lab.chromium.with(|sidecar| {
        let mut moved = raw(&format!(
            "<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\
             <url><loc>{}</loc></url></urlset>",
            Api::url("/")
        ));
        moved["final_url"] = json!(elsewhere);
        moved["redirects"] = json!([{
            "url": Api::url("/sitemap.xml"), "status": 302, "location": elsewhere,
        }]);
        sidecar.pages.insert(Api::url("/sitemap.xml"), moved);
    });
    let pool = api.lab.store().pool().clone();
    for statement in [
        "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN RAISE EXCEPTION 'refused' USING ERRCODE = '40001'; END $$",
        "CREATE TRIGGER refuse BEFORE INSERT ON results FOR EACH ROW EXECUTE FUNCTION refuse()",
    ] {
        sqlx::raw_sql(statement).execute(&pool).await.unwrap();
    }
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let body = json!({
        "type": "crawl", "seeds": [Api::url("/")], "use_sitemaps": true,
        "defaults": { "level": 3 },
    });
    let reply = api.post(&token, "/v1/jobs", &body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let work = api.work();
    let waits = |job: &Value| ended(job) || job["paused"]["reason"] == "store";
    let paused = api.job_until(&token, &id, waits).await;
    assert_eq!(paused["state"], "paused", "{paused}");
    assert_eq!(sitemap_requests(&api).await, [(true, 1, None, None)]);
    // How the page ended is noted where it was shown, which makes no reader:
    // no page is counted there.
    let store = api.lab.store().clone();
    let led = store.persona_domain_state();
    let states = led.list_for_domain("elsewhere.test").await.unwrap();
    assert_eq!(states.len(), 1, "{states:?}");
    assert_eq!(states[0].last_request_at, None, "{states:?}");
    sqlx::raw_sql("DROP TRIGGER refuse ON results")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE jobs SET paused_until = now() - interval '1 second'")
        .execute(&pool)
        .await
        .unwrap();
    let done = api.job_until(&token, &id, ended).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    let requests = sitemap_requests(&api).await;
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert_eq!(requests[0].3.as_deref(), Some("interrupted"));
    assert!(requests.iter().all(|(open, ..)| !open), "{requests:?}");
    let states = led.list_for_domain("elsewhere.test").await.unwrap();
    let readers = states
        .iter()
        .filter(|state| state.requests_today > 0 || state.last_request_at.is_some());
    assert_eq!(readers.count(), 0, "a reader elsewhere: {states:?}");
    work.stop().await;
    api.shut_down().await;
}

/// F306: a page that waited when its worker stopped is asked for with the
/// headers its origin may have, one an earlier release wrote down with all
/// of them too.
#[tokio::test]
async fn a_page_taken_up_again_has_the_headers_its_origin_may_have() {
    let rules = "defaults: { pacing: fast, active_hours: ignore, retries: 1, \
                 breaker_threshold: 2, breaker_pause: 30m }\ndomains: {}\n";
    let mut api = Api::start_with(3, 149, rules, quick).await;
    neighbours(&api);
    let site = [
        leaf(
            "/",
            &["http://maps.kage.test/wall", "http://maps.kage.test/after"],
        ),
        leaf("/after", &[]),
    ];
    serve(&api, &site, Duration::ZERO).await;
    Mock::given(method("GET"))
        .and(path("/wall"))
        .respond_with(
            ResponseTemplate::new(403)
                .insert_header("server", "cloudflare")
                .insert_header("cf-ray", "8f1-FRA")
                .set_body_raw(
                    "<html><head><title>Attention Required! | Cloudflare</title></head><body>\
                     <h1>Sorry, you have been blocked</h1><p>Cloudflare Ray ID: 8f1</p></body></html>",
                    "text/html; charset=utf-8",
                ),
        )
        .mount(&api.lab.site)
        .await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let body = json!({
        "type": "crawl", "seeds": [Api::url("/")],
        "defaults": {
            "level": 1,
            "headers": { "X-Api-Key": "k-1", "X-Requested-With": "kage-test" },
        },
    });
    let id = api.post(&token, "/v1/jobs", &body).await.json()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let work = api.work();
    api.job_until(&token, &id, |job| job["state"] == "paused")
        .await;
    work.stop().await;

    let pool = api.lab.store().pool();
    let kept: Value = sqlx::query_scalar(
        "SELECT input -> 'headers' FROM job_items WHERE input ->> 'url' LIKE '%/after'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(kept, json!({ "X-Requested-With": "kage-test" }));
    // As an earlier release wrote it, and the site's pause is over.
    for change in [
        "UPDATE job_items SET input = jsonb_set(input, '{headers,X-Api-Key}', '\"k-1\"'), \
         not_before = NULL",
        "UPDATE jobs SET paused_until = now()",
        "DELETE FROM domain_breakers",
    ] {
        sqlx::query(change).execute(pool).await.unwrap();
    }

    let work = api.work();
    api.job_until(&token, &id, ended).await;
    let after: Vec<_> = asked_with(&api)
        .await
        .into_iter()
        .filter(|(at, ..)| at.ends_with("/after"))
        .collect();
    let expected = (
        "maps.kage.test/after".to_owned(),
        None,
        Some("kage-test".to_owned()),
    );
    assert_eq!(after, [expected]);
    work.stop().await;
    api.shut_down().await;
}

/// Letters and digits that do not repeat, as a signed token has them: a
/// text Postgres cannot make shorter.
fn token(length: usize) -> String {
    const LETTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    (0..length)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            char::from(LETTERS[usize::try_from(state % 62).unwrap()])
        })
        .collect()
}

/// F520: one long link, a signed one for example, is a link like another:
/// the crawl reads it and the pages after it.
#[tokio::test]
async fn a_long_link_is_read_and_stops_no_crawl() {
    let mut api = Api::start_with(2, 149, FAST, quick).await;
    let long: &'static str = format!("/long?signature={}", token(6000)).leak();
    let site = [
        leaf("/", &[long, "/b"]),
        leaf("/long", &["/after"]),
        leaf("/after", &[]),
        leaf("/b", &[]),
    ];
    serve(&api, &site, Duration::ZERO).await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let body = json!({
        "type": "crawl", "seeds": [Api::url("/")], "defaults": { "level": 1 },
    });
    let reply = api.post(&token, "/v1/jobs", &body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    let id = reply.json()["id"].as_str().unwrap().to_owned();

    let work = api.work();
    let done = api.job_until(&token, &id, ended).await;

    assert_eq!(done["state"], "succeeded", "{done}");
    let read = paths(&api.job_items(&token, &id).await);
    assert_eq!(read, ["/", long, "/after", "/b"]);
    work.stop().await;
    api.shut_down().await;
}
