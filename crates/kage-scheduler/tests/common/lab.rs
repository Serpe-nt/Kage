//! Everything between a fetch order and the wire, for real, on one
//! machine:
//!
//! - [`TestDb`]: a throwaway Postgres with the schema applied.
//! - [`ListProvider`]: a provider whose proxies are [`TestProxy`]s.
//! - [`MockSidecar`]: a sidecar that answers the contract: it generates
//!   personas, opens a persona's context once and hands the same one back,
//!   answers navigations with what a test set for a URL, walks a flow
//!   step by step over the same pages, keeps the cookies a context holds
//!   per origin, so that what is imported can be exported again, and
//!   answers the health, metrics and self-test questions of the API.
//! - [`Lab`]: the pool, the persona manager with the forwarder as its
//!   egress, the scheduler over the store, the real executor and the
//!   pipeline, and a site behind the provider's proxies.
//!
//! The clock is the system's: real sockets do not wait on a paused timer.
//! The tests therefore run with the `fast` pacing profile and short
//! pauses.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use jiff::Timestamp;
use kage_browser::contract::EXAMPLES_JSON;
use kage_core::alert::{AlertSink, MemoryAlertSink};
use kage_core::config::Config;
use kage_core::domain::{Engine, GeoRecord, Persona, Proxy, ProxyProviderKind};
use kage_core::duration::HumanDuration;
use kage_core::ids::ProxyId;
use kage_core::policy::PolicyStore;
use kage_core::schedule::breaker::BreakerRules;
use kage_core::secret::Secret;
use kage_core::seed::Seed;
use kage_http::{ClientFactory, HopResolver, HttpSettings, StoreCookies};
use kage_persona::{BrowserGate, Egress, PersonaManager, PersonaParts, Sidecars};
use kage_proxy::machine::{ExitObservation, ProbeReport};
use kage_proxy::provider::{Capabilities, ProviderError, ProviderProxy, ProxyProvider};
use kage_proxy::{Clock, CredentialCipher, Pool, PoolParts, PoolRules, SystemClock};
use kage_scheduler::{
    AttemptExecutor, Backend, Forwarder, ForwarderSettings, PathExecutor, Pipeline,
    PipelineSettings, PoolRoutes, Routes, Scheduler, SchedulerGate, StoreBackend, Tokens, Verdicts,
    cooldown_rules, planner_rules,
};
use kage_store::Store;
use serde_json::{Value, json};
use sqlx::postgres::PgPoolOptions;
use tempfile::TempDir;
use testcontainers::runners::AsyncRunner;
use testcontainers::{ContainerAsync, ImageExt};
use testcontainers_modules::postgres::Postgres;
use tokio::sync::oneshot;
use url::Url;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

use super::policies;
use super::proxy::{PROXY_PASS, PROXY_USER, TestProxy};

/// The Postgres release the compose file pins (docs/versions.md).
const POSTGRES_TAG: &str = "17.11-trixie";

/// A master key for tests.
pub const MASTER_KEY: &str = "0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f";

/// The name the site is reached by.
pub const SITE: &str = "shop.kage.test";

/// How long a mock browser says a flow dwelt on each page a `goto` brought,
/// whatever it was asked for.
pub const FLOW_DWELL_MS: u64 = 1_700;

/// A name of the operator's own network: it resolves to a private address
/// under the lab's lookups.
pub const HIDDEN: &str = "hidden.kage.test";

/// The host's lookups in the lab under `security.resolve_on_host`: never
/// the system's, so that nothing here asks a resolver of the network. Every
/// name of the lab is a public address but [`HIDDEN`] and those `moved`,
/// which are private; a name the table does not know cannot be looked up.
#[derive(Debug, Default)]
pub struct LabNames {
    /// Every name looked up, in order.
    pub asked: Mutex<Vec<String>>,
    /// Names that have moved into the private network since.
    pub moved: Mutex<Vec<String>>,
    /// Names of the operator's own network, which are this machine.
    pub here: Mutex<Vec<String>>,
    /// The names the configuration lets be private, as the resolver of
    /// `kage serve` knows them.
    listed: Vec<String>,
}

#[async_trait]
impl HopResolver for LabNames {
    async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>, String> {
        self.asked.lock().unwrap().push(host.to_owned());
        let moved = self.moved.lock().unwrap().iter().any(|name| name == host);
        let here = self.here.lock().unwrap().iter().any(|name| name == host);
        match host {
            _ if here => Ok(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
            name if moved || name == HIDDEN => Ok(vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 9))]),
            name if name.ends_with(".kage.test") => {
                Ok(vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))])
            }
            _ => Err(format!("{host} is not a name of the lab")),
        }
    }

    fn may_be_private(&self, host: &str) -> bool {
        self.listed.iter().any(|name| name == host)
    }
}

/// A Postgres server that lives as long as this value, with every
/// migration applied.
pub struct TestDb {
    pub store: Store,
    pub url: String,
    _container: ContainerAsync<Postgres>,
}

impl TestDb {
    pub async fn migrated() -> Self {
        let container = Postgres::default()
            .with_tag(POSTGRES_TAG)
            .start()
            .await
            .expect("cannot start the Postgres test container; is Docker running?");
        let host = container.get_host().await.unwrap();
        let port = container.get_host_port_ipv4(5432).await.unwrap();
        let url = format!("postgres://postgres:postgres@{host}:{port}/postgres");
        let pool = PgPoolOptions::new()
            .max_connections(8)
            .connect(&url)
            .await
            .expect("cannot connect to the Postgres test container");
        let store = Store::from_pool(pool);
        store.migrate().await.unwrap();
        Self {
            store,
            url,
            _container: container,
        }
    }
}

// --- Provider ----------------------------------------------------------------

/// A provider whose list a test edits.
#[derive(Debug, Default)]
pub struct ListProvider {
    proxies: Mutex<Vec<ProviderProxy>>,
    /// Bytes the provider says each proxy carried, in all.
    traffic: Mutex<u64>,
}

impl ListProvider {
    /// Lists a proxy in `country` that is `proxy`, and returns the
    /// provider's id for it.
    pub fn add(&self, country: &str, proxy: &TestProxy) -> String {
        let mut proxies = self.proxies.lock().unwrap();
        let number = proxies.len() + 1;
        let provider_ref = format!("p-{number}-{}", uuid::Uuid::now_v7().simple());
        proxies.push(ProviderProxy {
            provider_ref: provider_ref.clone(),
            host: proxy.addr.ip().to_string(),
            port: proxy.addr.port(),
            username: Secret::new(PROXY_USER),
            password: Secret::new(PROXY_PASS),
            country: country.parse().ok(),
            locale: None,
            timezone: None,
            city: None,
            asn: None,
            valid: Some(true),
        });
        provider_ref
    }

    /// What the provider reports as carried from now on.
    pub fn set_traffic(&self, bytes: u64) {
        *self.traffic.lock().unwrap() = bytes;
    }
}

#[async_trait]
impl ProxyProvider for ListProvider {
    fn kind(&self) -> ProxyProviderKind {
        ProxyProviderKind::Static
    }

    // A declared list: it lists, and the rest is the trait's "unsupported".
    fn capabilities(&self) -> Capabilities {
        Capabilities::LIST_ONLY
    }

    async fn list(&self) -> Result<Vec<ProviderProxy>, ProviderError> {
        Ok(self.proxies.lock().unwrap().clone())
    }
}

// --- Sidecar -----------------------------------------------------------------

/// The contract's first example of a schema.
pub fn example(schema: &str) -> Value {
    let examples: Value = serde_json::from_str(EXAMPLES_JSON).unwrap();
    examples[schema][0].clone()
}

/// A document long enough to be a page and not a wall.
pub fn article(title: &str) -> String {
    format!(
        "<!DOCTYPE html><html><head><title>{title}</title></head><body><h1>{title}</h1>{}</body></html>",
        "<p>The council met on Tuesday and agreed on the budget for the coming year.</p>"
            .repeat(60)
    )
}

/// Something a test does once, when the next flow is asked for: after the
/// attempt is under way and before the sidecar answers it.
pub struct OnFlow(pub Box<dyn FnOnce() + Send>);

impl std::fmt::Debug for OnFlow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OnFlow")
    }
}

/// What a mock sidecar was asked, and what it answers.
#[derive(Debug)]
#[allow(clippy::struct_excessive_bools)] // Independent answers a test sets one of.
pub struct SidecarState {
    /// The browser major the engine bundles.
    pub major: u64,
    /// Contexts the container holds at once.
    pub capacity: usize,
    /// The open contexts: by persona, the context and the request that
    /// opened it.
    pub contexts: BTreeMap<String, (String, Value)>,
    /// What the next navigations answer, before anything set per URL:
    /// each is laid over a served page.
    pub next_pages: VecDeque<Value>,
    /// What a navigation to a URL answers, laid over a served page.
    pub pages: HashMap<String, Value>,
    /// The cookies a context holds, by origin.
    pub cookies: HashMap<String, Vec<Value>>,
    /// The tab of each open context: the pages it went to, the open one
    /// last. A click on a page it went back to drops what came after it.
    pub tabs: HashMap<String, Vec<String>>,
    /// The name each open context's tab was last used under (contract
    /// 1.7.0, F96): a navigation under that name goes on in the tab, any
    /// other name or none starts a fresh one, and a flow leaves it nobody's.
    pub tab_names: HashMap<String, Option<String>>,
    /// Pages whose scrolling ends elsewhere than at the depth asked for:
    /// by URL, how far down it came and why it ended there.
    pub scrolls: HashMap<String, (f64, String)>,
    /// Addresses whose link the page that holds it shows no more.
    pub unlinked: HashSet<String>,
    /// The entries a page's own script adds to the tab once it is read, by
    /// the page's URL (`history.pushState`).
    pub adds: HashMap<String, Vec<String>>,
    /// Requests, by operation, in order.
    pub generated: Vec<Value>,
    pub upgraded: Vec<Value>,
    pub opened: Vec<Value>,
    pub closed: Vec<String>,
    pub navigated: Vec<Value>,
    /// The flows that were asked for, each with its context.
    pub flows: Vec<Value>,
    /// What the next flows do other than succeed, one entry per flow:
    /// `fail: { index, error }` ends it at a step (one that acts has asked
    /// by then, unless `fail.asked` is false), `captures: { "<index>":
    /// page }` is laid over a step's capture, `final: page` over the page
    /// it ends on, and `interrupted: true` ends the answer without its
    /// final event.
    pub next_flows: VecDeque<Value>,
    /// The permits of the flows that asked to act (F388) and were let.
    pub permitted: Vec<Value>,
    /// Whether a flow has given up by the time it is let act.
    pub gives_up: bool,
    /// It knows nothing of the permit it is asked about, as one started anew.
    pub forgets_permits: bool,
    /// How long the next flows take to answer.
    pub flow_delay: Option<Duration>,
    /// How long the next pages take to answer; the context is busy for as
    /// long, whether its caller waited or hung up (F675).
    pub page_delay: Option<Duration>,
    /// How long a context takes to close; the sidecar answers only then.
    pub close_delay: Option<Duration>,
    /// Run when the next page or flow is asked for, then dropped.
    pub on_flow: Option<OnFlow>,
    pub exported: Vec<Value>,
    pub imported: Vec<Value>,
    /// Self-tests that were asked for.
    pub selftested: Vec<Value>,
    /// What a self-test answers, laid over a passing report.
    pub selftest: Option<Value>,
    /// Whether the container answers its health question.
    pub healthy: bool,
    /// The contract version it says it speaks.
    pub contract: String,
    /// Until when a context runs the operation it was last asked for,
    /// whether its caller waited or hung up: a flow is busy for its
    /// `flow_delay`. Meanwhile every operation on it is refused
    /// `context_busy`, as the real sidecar refuses a second one (spec
    /// §10.1); these are counted in `refused_busy`.
    pub busy_until: HashMap<String, std::time::Instant>,
    pub refused_busy: Vec<String>,
    /// How many opens are still to be refused `context_busy`: the browser
    /// the persona had before is closing (spec §10.6, F266).
    pub closing: usize,
    /// How many opens are still to fail: the browser does not start.
    pub not_starting: usize,
    /// While set, every operation on a context fails `internal`: a
    /// sidecar that cannot say what its contexts run. They are counted in
    /// `failed`.
    pub failing: bool,
    pub failed: Vec<String>,
    /// While set, a state export is answered only after two minutes: a
    /// sidecar whose event loop a busy browser starves. They are counted
    /// in `stalled_asks`.
    pub stalled: bool,
    pub stalled_asks: usize,
    /// Contexts whose browser is to be replaced (spec §10.6): an open does
    /// it, under the same id and answered as not reused. One that met the
    /// context busy has it replaced once the operation ended: the context
    /// is busy for a second more.
    pub worn: HashSet<String>,
    /// The cookies put into the browser each context has now, by name.
    pub in_browser: HashMap<String, Vec<String>>,
}

impl SidecarState {
    /// Whether the context runs an operation now.
    fn runs(&self, context: &str) -> bool {
        self.busy_until
            .get(context)
            .is_some_and(|until| *until > std::time::Instant::now())
    }

    /// Puts a fresh browser in place of a worn one: its tab and what was
    /// put into it are gone. `false` when the context's is not worn.
    fn replace(&mut self, context: &str) -> bool {
        let worn = self.worn.remove(context);
        if worn {
            self.in_browser.remove(context);
            self.tabs.remove(context);
            self.tab_names.remove(context);
        }
        worn
    }
}

struct SidecarResponder {
    engine: Engine,
    state: Arc<Mutex<SidecarState>>,
}

fn refusal(status: u16, code: &str, message: &str) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_json(json!({ "code": code, "message": message }))
}

/// The `User-Agent` of an engine's browser of `major`.
pub fn user_agent(engine: Engine, major: u64) -> String {
    match engine {
        Engine::Chromium => format!(
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) \
             Chrome/{major}.0.0.0 Safari/537.36"
        ),
        Engine::Firefox => format!(
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:{major}.0) Gecko/20100101 \
             Firefox/{major}.0"
        ),
    }
}

impl SidecarResponder {
    fn generate(&self, request: &Value) -> ResponseTemplate {
        let mut state = self.state.lock().unwrap();
        state.generated.push(request.clone());
        let seed = request["seed"].as_str().unwrap_or_default().to_owned();
        let os = request["claimed_os"].as_str().unwrap_or("linux").to_owned();
        let screen = json!({
            "width": request["screen"]["min_width"].as_u64().unwrap_or(1920),
            "height": request["screen"]["min_height"].as_u64().unwrap_or(1080),
            "dpr": 1,
            "color_depth": 24,
        });
        let mut answer = example("GeneratePersonaResponse");
        answer["fingerprint"] = json!({
            "schema": 1,
            "seed": seed,
            "claimed_os": os,
            "native": { "screen": screen, "hardware_concurrency": 8 },
        });
        self.sum_up(&mut answer, state.major);
        answer["summary"]["languages"] = request["languages"].clone();
        ResponseTemplate::new(200).set_body_json(answer)
    }

    /// The summary of the document in `answer` as a browser of `major` has it.
    fn sum_up(&self, answer: &mut Value, major: u64) {
        let document = answer["fingerprint"].clone();
        let summary = &mut answer["summary"];
        summary["engine"] = json!(self.engine.as_str());
        summary["claimed_os"] = document["claimed_os"].clone();
        summary["browser_major"] = json!(major);
        summary["browser_version"] = json!(format!("{major}.0.1"));
        summary["user_agent"] = json!(user_agent(self.engine, major));
        summary["screen"] = document["native"]["screen"].clone();
        summary["hardware_concurrency"] = document["native"]["hardware_concurrency"].clone();
        summary["seed"] = document["seed"].clone();
    }

    /// Moves a document to the major the engine runs. The mock's documents
    /// name none, so it takes each for an older one.
    fn upgrade(&self, request: &Value) -> ResponseTemplate {
        let mut state = self.state.lock().unwrap();
        state.upgraded.push(request.clone());
        let mut answer = example("UpgradePersonaResponse");
        answer["upgraded"] = json!(true);
        answer["fingerprint"] = request["fingerprint"].clone();
        self.sum_up(&mut answer, state.major);
        ResponseTemplate::new(200).set_body_json(answer)
    }

    fn open(state: &mut SidecarState, body: Value) -> ResponseTemplate {
        let persona = body["persona_id"].as_str().unwrap_or_default().to_owned();
        state.opened.push(body.clone());
        let mut answer = example("OpenContextResponse");
        answer["persona_id"] = json!(persona);
        if let Some((context, opened_with)) = state.contexts.get(&persona).cloned() {
            if opened_with != body {
                return refusal(
                    409,
                    "context_conflict",
                    "the persona's context is open with other parameters",
                );
            }
            answer["context_id"] = json!(context);
            let runs = state.runs(&context);
            let replaced = state.replace(&context);
            if runs
                && replaced
                && let Some(until) = state.busy_until.get_mut(&context)
            {
                *until += Duration::from_secs(1);
            }
            answer["reused"] = json!(runs || !replaced);
            return ResponseTemplate::new(200).set_body_json(answer);
        }
        if state.contexts.len() >= state.capacity {
            return refusal(429, "context_limit", "this container is full");
        }
        let context = uuid::Uuid::now_v7().to_string();
        answer["context_id"] = json!(context);
        answer["reused"] = json!(false);
        state.contexts.insert(persona, (context, body));
        ResponseTemplate::new(200).set_body_json(answer)
    }

    /// A page of `url` as a browser brings it back, before anything a
    /// test laid over it.
    fn served(url: &str) -> Value {
        let mut page = example("PageResult");
        page["url"] = json!(url);
        page["final_url"] = json!(url);
        page["redirects"] = json!([]);
        page["documents"] = json!([]);
        page["documents_unanswered"] = json!([]);
        page["documents_truncated"] = json!(false);
        page["status"] = json!(200);
        page["error"] = Value::Null;
        page["headers"] = json!([{ "name": "content-type", "value": "text/html; charset=utf-8" }]);
        page["title"] = json!("A page");
        page["dom_html"] = json!(article("A page"));
        page["raw_body"] = Value::Null;
        page["xhr"] = json!([]);
        page["console"] = json!([]);
        page["challenge"] = json!({
            "vendors": [], "script_hosts": [], "iframe_hosts": [],
            "interstitial": false, "marker": null, "resolved": null, "waited_ms": 0,
        });
        page["screenshot"] = Value::Null;
        page["pdf"] = Value::Null;
        page
    }

    /// A saved file of plain ASCII is cut where the sidecar cuts it, at
    /// `max_file_bytes`, else at `max_body_bytes`.
    fn cut_file(asked: &Value, page: &mut Value) {
        let limit = asked["max_file_bytes"]
            .as_u64()
            .or_else(|| asked["max_body_bytes"].as_u64())
            .and_then(|limit| usize::try_from(limit).ok());
        let body = &page["raw_body"];
        if !page["download"].is_object() || body["encoding"] != "utf8" {
            return;
        }
        if let (Some(data), Some(limit)) = (body["data"].as_str(), limit)
            && data.len() > limit
        {
            let kept = data[..limit].to_owned();
            page["raw_body"]["data"] = json!(kept);
            page["raw_body"]["truncated"] = json!(true);
        }
    }

    fn lay(page: &mut Value, over: Option<Value>) {
        if let Some(Value::Object(over)) = over {
            for (key, value) in over {
                page[key.as_str()] = value;
            }
        }
    }

    /// The documents a tab went through that was led to its page by redirects
    /// alone, or by the script that brought it to the address it shows: what
    /// a page says of a test that names none.
    fn went_through(page: &Value) -> Vec<String> {
        let web = |url: &Url| matches!(url.scheme(), "http" | "https");
        let mut asked = Vec::new();
        asked.extend(page["url"].as_str().and_then(|url| Url::parse(url).ok()));
        for hop in page["redirects"].as_array().into_iter().flatten() {
            let from = hop["url"].as_str().and_then(|url| Url::parse(url).ok());
            let to = from
                .as_ref()
                .zip(hop["location"].as_str())
                .and_then(|(from, to)| from.join(to).ok());
            asked.extend(from.into_iter().chain(to));
        }
        // The tab of an answer with no page stays where it was.
        if page["error"]["code"] != "aborted" {
            asked.extend(
                page["final_url"]
                    .as_str()
                    .and_then(|url| Url::parse(url).ok()),
            );
        }
        for url in &mut asked {
            url.set_fragment(None);
        }
        asked.retain(web);
        asked.dedup();
        asked.iter().map(Url::to_string).collect()
    }

    /// What a browser with one tab says of a navigation's behavior: how it
    /// arrived, the patience it was given and where its scrolling ended. A
    /// link on a page the persona has been reading is clicked when the tab
    /// holds that page, the open one or at most `max_backs` before it; else
    /// the address is typed, and the report says how far the persona went
    /// back where it found the page and not the link.
    fn behave(state: &mut SidecarState, context: &str, asked: &Value, page: &mut Value) {
        let behavior = &asked["behavior"];
        let url = asked["url"].as_str().unwrap_or_default().to_owned();
        // The tab the navigation names (F96): the open tab
        // goes on only under the name it was last used under; any other
        // name, or none, starts a fresh tab that holds nothing.
        let named = asked["tab"].as_str().map(str::to_owned);
        let last = state.tab_names.insert(context.to_owned(), named.clone());
        if named.is_none() || named != last.flatten() {
            state.tabs.remove(context);
        }
        let tab = state.tabs.entry(context.to_owned()).or_default();
        // A consent dialog is answered only where the navigation asked
        // (F89): the lab's pages show one, which the persona refuses,
        // accepts or leaves as asked for the site that shows it (F313).
        if page["behavior"].is_object() {
            page["behavior"]["consent"] = Value::Null;
        }
        let shown = Url::parse(page["final_url"].as_str().unwrap_or(&url)).ok();
        let host = shown.as_ref().and_then(Url::host_str).unwrap_or_default();
        let setting = behavior["consent"]["sites"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|site| {
                let domain = site["domain"].as_str().unwrap();
                host == domain || host.ends_with(&format!(".{domain}"))
            })
            .max_by_key(|site| site["domain"].as_str().map(str::len))
            .map_or(&behavior["consent"]["answer"], |site| &site["answer"]);
        if let Some(answer) = setting.as_str().filter(|answer| *answer != "leave") {
            page["behavior"]["consent"] = json!({
                "outcome": "answered", "platform": "onetrust",
                "asked": answer, "answered": answer, "layer": 2,
            });
        }
        if !behavior.is_object() {
            tab.push(url);
            return;
        }
        let entry = &behavior["entry"];
        page["behavior"]["entry"] = entry["from_url"].as_str().map_or(Value::Null, |from| {
            let max_backs = usize::try_from(entry["max_backs"].as_u64().unwrap()).unwrap();
            let backs = tab
                .iter()
                .rev()
                .take(max_backs + 1)
                .position(|held| held == from);
            if let Some(backs) = backs {
                tab.truncate(tab.len() - backs);
            }
            let clicked = backs.is_some() && !state.unlinked.contains(&url);
            json!({
                "outcome": if clicked { "arrived" } else { "fell_back" },
                "from_url": from,
                "referer": clicked.then_some(from),
                "backs": backs,
            })
        });
        tab.push(url.clone());
        page["behavior"]["patience_ms"] = behavior["patience_ms"].clone();
        let depth = behavior["scroll_depth"].as_f64();
        page["behavior"]["scroll_reached"] = json!(depth);
        page["behavior"]["scroll_ended_by"] = json!(depth.map(|_| "depth"));
        if let (Some(_), Some((reached, why))) = (depth, state.scrolls.get(&url)) {
            page["behavior"]["scroll_reached"] = json!(reached);
            page["behavior"]["scroll_ended_by"] = json!(why);
        }
        if let Some(seed) = behavior["seed"].as_str() {
            page["behavior"]["seed"] = json!(seed);
        }
    }

    fn navigate(state: &mut SidecarState, context: &str, body: Value) -> ResponseTemplate {
        if let Some(OnFlow(hook)) = state.on_flow.take() {
            hook();
        }
        let url = body["url"].as_str().unwrap_or_default().to_owned();
        let mut page = Self::served(&url);
        // A page has the links it was asked for and no others.
        if body["capture"]["links"] != json!(true) {
            page["links"] = Value::Null;
            page["links_truncated"] = json!(false);
        }
        Self::behave(state, context, &body, &mut page);
        let over = state
            .next_pages
            .pop_front()
            .or_else(|| state.pages.get(&url).cloned());
        let named = over
            .as_ref()
            .is_some_and(|over| over["documents"].is_array());
        Self::lay(&mut page, over);
        if !named {
            page["documents"] = json!(Self::went_through(&page));
        }
        Self::cut_file(&body, &mut page);
        if page["error"]["code"] == "aborted" {
            // A file, or an answer with no content: the tab stays on its page.
            state.tabs.get_mut(context).and_then(Vec::pop);
        // The tab shows a page at the address it ended on.
        } else if let (Some(shown), Some(at)) = (
            state.tabs.get_mut(context).and_then(|tab| tab.last_mut()),
            page["final_url"].as_str(),
        ) {
            at.clone_into(shown);
        }
        if let (Some(added), Some(tab)) = (state.adds.get(&url), state.tabs.get_mut(context)) {
            tab.extend(added.iter().cloned());
        }
        let mut asked = body;
        asked["context_id"] = json!(context);
        asked["in_browser"] = json!(state.in_browser.get(context).cloned().unwrap_or_default());
        state.navigated.push(asked);
        let mut answer = ResponseTemplate::new(200).set_body_json(page);
        if let Some(delay) = state.page_delay {
            answer = answer.set_delay(delay);
            state
                .busy_until
                .insert(context.to_owned(), std::time::Instant::now() + delay);
        }
        answer
    }

    /// Walks a flow: a `goto` moves to its URL, a `back` to the page
    /// before, every other step stays; `extract`, `screenshot` and `pdf`
    /// capture the page the flow is on. One line per step, then the final
    /// one.
    fn flow(state: &mut SidecarState, context: &str, body: Value) -> ResponseTemplate {
        if let Some(OnFlow(hook)) = state.on_flow.take() {
            hook();
        }
        // A flow starts in a fresh tab and leaves it nobody's (F96).
        state.tabs.remove(context);
        state.tab_names.insert(context.to_owned(), None);
        let script = state.next_flows.pop_front().unwrap_or(Value::Null);
        let fail_at = script["fail"]["index"].as_u64();
        let paced = !body["behavior"]["pace"].is_null();
        let mut url = String::from("about:blank");
        let mut history: Vec<String> = Vec::new();
        let mut arrived = 0_u64;
        let mut lines: Vec<String> = Vec::new();
        let mut ok = true;
        let mut asked_to_act = false;
        let actions = body["actions"].as_array().cloned().unwrap_or_default();
        for (index, action) in actions
            .iter()
            .zip(0_u64..)
            .map(|(action, index)| (index, action))
        {
            let name = action["action"].as_str().unwrap_or_default();
            let failed = fail_at == Some(index);
            if !asked_to_act
                && matches!(name, "click" | "type" | "press" | "select")
                && !(failed && script["fail"]["asked"] == json!(false))
            {
                asked_to_act = true;
                let permit = uuid::Uuid::now_v7();
                lines.push(json!({ "type": "acts", "index": index, "permit": permit }).to_string());
            }
            if !failed {
                match name {
                    "goto" => {
                        arrived += 1;
                        history.push(std::mem::take(&mut url));
                        action["url"]
                            .as_str()
                            .unwrap_or_default()
                            .clone_into(&mut url);
                    }
                    "back" => {
                        if let Some(before) = history.pop() {
                            url = before;
                        }
                    }
                    _ => {}
                }
            }
            let capture =
                (!failed && matches!(name, "extract" | "screenshot" | "pdf")).then(|| {
                    let mut page = Self::served(&url);
                    Self::lay(&mut page, state.pages.get(&url).cloned());
                    Self::lay(
                        &mut page,
                        script["captures"].get(index.to_string()).cloned(),
                    );
                    page
                });
            lines.push(
                json!({
                    "type": "step",
                    "index": index,
                    "action": name,
                    "ok": !failed,
                    "duration_ms": 12 + index,
                    "paced_ms": paced.then_some(7),
                    "error": failed.then(|| script["fail"]["error"].clone()),
                    "capture": capture,
                    // The tabs the script says this step's page opened (F184).
                    "opened_tabs": script["opened"].get(index.to_string()).cloned().unwrap_or(json!([])),
                })
                .to_string(),
            );
            if failed {
                ok = false;
                break;
            }
        }
        if script["interrupted"].as_bool() != Some(true) {
            let mut result = Self::served(&url);
            // What the persona did is the flow's to say, not its last page's.
            let mut done = result["behavior"].take();
            Self::lay(&mut result, state.pages.get(&url).cloned());
            Self::lay(&mut result, script.get("final").cloned());
            // Every page a `goto` brought was dwelt on; the hand moved once
            // for each.
            for (name, value) in [
                ("dwell_ms", json!(FLOW_DWELL_MS * arrived)),
                ("moves", json!(arrived)),
                ("notches", json!(0)),
                ("entry", Value::Null),
                ("patience_ms", Value::Null),
                ("scroll_reached", Value::Null),
                ("scroll_ended_by", Value::Null),
                ("consent", Value::Null),
            ] {
                done[name] = value;
            }
            let done = (paced && arrived > 0).then_some(done);
            lines.push(
                json!({ "type": "final", "ok": ok, "result": result, "behavior": done })
                    .to_string(),
            );
        }
        let mut asked = body;
        asked["context_id"] = json!(context);
        state.flows.push(asked);
        let mut answer = ResponseTemplate::new(200)
            .set_body_raw(lines.join("\n") + "\n", "application/x-ndjson");
        if let Some(delay) = state.flow_delay {
            answer = answer.set_delay(delay);
            state
                .busy_until
                .insert(context.to_owned(), std::time::Instant::now() + delay);
        }
        answer
    }
}

/// Puts imported cookies into a mock browser's: each replaces the same
/// cookie, and one that expired deletes it.
fn put_cookies(held: &mut Vec<Value>, cookies: Vec<Value>) {
    let key = |cookie: &Value| {
        ["domain", "host_only", "path", "name"].map(|field| cookie[field].to_string())
    };
    for cookie in cookies {
        held.retain(|other| key(other) != key(&cookie));
        let gone = cookie["expires_at"]
            .as_str()
            .is_some_and(|at| at.parse::<Timestamp>().unwrap() <= Timestamp::now());
        if !gone {
            held.push(cookie);
        }
    }
}

impl Respond for SidecarResponder {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let path = request.url.path().to_owned();
        let body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
        let method = request.method.as_str();
        if method == "POST" && path == "/v1/personas/generate" {
            return self.generate(&body);
        }
        if method == "POST" && path == "/v1/personas/upgrade" {
            return self.upgrade(&body);
        }
        let mut state = self.state.lock().unwrap();
        if method == "GET" && path == "/v1/health" {
            if !state.healthy {
                return ResponseTemplate::new(503);
            }
            let mut health = example("HealthResponse");
            health["engine"] = json!(self.engine.as_str());
            health["contract_version"] = json!(state.contract);
            return ResponseTemplate::new(200).set_body_json(health);
        }
        if method == "GET" && path == "/v1/metrics" {
            let engine = self.engine.as_str();
            return ResponseTemplate::new(200).set_body_string(format!(
                "# HELP sidecar_contexts_open Open persona contexts\n\
                 # TYPE sidecar_contexts_open gauge\n\
                 sidecar_contexts_open{{engine=\"{engine}\"}} {}\n\
                 # HELP sidecar_navigation_duration_seconds Time a navigation took\n\
                 # TYPE sidecar_navigation_duration_seconds histogram\n\
                 sidecar_navigation_duration_seconds_bucket{{engine=\"{engine}\",le=\"+Inf\"}} {navigated}\n\
                 sidecar_navigation_duration_seconds_sum{{engine=\"{engine}\"}} 1.5\n\
                 sidecar_navigation_duration_seconds_count{{engine=\"{engine}\"}} {navigated}\n",
                state.contexts.len(),
                navigated = state.navigated.len(),
            ));
        }
        if method == "POST" && path == "/v1/contexts" {
            if state.closing > 0 {
                state.closing -= 1;
                return refusal(409, "context_busy", "the browser before has not closed yet");
            }
            if state.not_starting > 0 {
                state.not_starting -= 1;
                return refusal(502, "browser_launch_failed", "the browser did not start");
            }
            return Self::open(&mut state, body);
        }
        let Some(rest) = path.strip_prefix("/v1/contexts/") else {
            return ResponseTemplate::new(404);
        };
        let (context, operation) = rest.split_once('/').unwrap_or((rest, ""));
        let known = state.contexts.values().any(|(open, _)| open == context);
        if !known {
            return refusal(404, "context_not_found", "no such context");
        }
        if state.failing {
            state.failed.push(format!("{method} {operation}"));
            return refusal(500, "internal", "the sidecar failed");
        }
        // Beside the flow that waits for it.
        if operation == "flow/permit" {
            if state.forgets_permits {
                return refusal(404, "permit_unknown", "no flow asked with it");
            }
            let taken = !state.gives_up;
            if taken {
                state.permitted.push(body["permit"].clone());
            }
            return ResponseTemplate::new(200).set_body_json(json!({ "taken": taken }));
        }
        // A server that stops has what runs there end with its browser.
        let ends = method == "DELETE" && request.url.query() == Some("end=true");
        if state.runs(context) && !ends {
            state.refused_busy.push(format!("{method} {operation}"));
            return refusal(
                409,
                "context_busy",
                "the context is running another operation",
            );
        }
        match (method, operation) {
            ("DELETE", "") => {
                state.contexts.retain(|_, (open, _)| open != context);
                state.tabs.remove(context);
                state.tab_names.remove(context);
                state.closed.push(context.to_owned());
                ResponseTemplate::new(204).set_delay(state.close_delay.unwrap_or_default())
            }
            ("POST", "navigate") => Self::navigate(&mut state, context, body),
            ("POST", "flow") => Self::flow(&mut state, context, body),
            ("POST", "selftest") => {
                let mut report = example("SelftestResponse");
                report["passed"] = json!(true);
                report["complete"] = json!(true);
                report["score"] = json!(100);
                for finding in report["findings"].as_array_mut().into_iter().flatten() {
                    finding["status"] = json!("pass");
                }
                if let Some(Value::Object(over)) = state.selftest.clone() {
                    for (key, value) in over {
                        report[key.as_str()] = value;
                    }
                }
                state.selftested.push(body);
                ResponseTemplate::new(200).set_body_json(report)
            }
            ("POST", "state/export") => {
                let origin = body["origin"].as_str().unwrap_or_default().to_owned();
                let mut answer = example("ExportStateResponse");
                answer["origin"] = json!(origin);
                answer["cookies"] = json!(state.cookies.get(&origin).cloned().unwrap_or_default());
                answer["local_storage"] = json!([]);
                state.exported.push(body);
                if state.stalled {
                    state.stalled_asks += 1;
                    return ResponseTemplate::new(200)
                        .set_body_json(answer)
                        .set_delay(Duration::from_secs(120));
                }
                ResponseTemplate::new(200).set_body_json(answer)
            }
            ("POST", "state/import") => {
                let origin = body["origin"].as_str().unwrap_or_default().to_owned();
                let cookies = body["cookies"].as_array().cloned().unwrap_or_default();
                let imported = cookies.len();
                state
                    .in_browser
                    .entry(context.to_owned())
                    .or_default()
                    .extend(
                        cookies
                            .iter()
                            .map(|cookie| cookie["name"].as_str().unwrap_or_default().to_owned()),
                    );
                put_cookies(state.cookies.entry(origin).or_default(), cookies);
                state.imported.push(body);
                ResponseTemplate::new(200).set_body_json(json!({
                    "imported": imported,
                    "rejected": [],
                }))
            }
            _ => ResponseTemplate::new(404),
        }
    }
}

/// A mock of one engine's sidecar.
pub struct MockSidecar {
    server: MockServer,
    state: Arc<Mutex<SidecarState>>,
}

impl MockSidecar {
    pub async fn start(engine: Engine, major: u64) -> Self {
        let state = Arc::new(Mutex::new(SidecarState {
            major,
            capacity: 3,
            contexts: BTreeMap::new(),
            next_pages: VecDeque::new(),
            pages: HashMap::new(),
            cookies: HashMap::new(),
            tabs: HashMap::new(),
            tab_names: HashMap::new(),
            scrolls: HashMap::new(),
            generated: Vec::new(),
            upgraded: Vec::new(),
            opened: Vec::new(),
            closed: Vec::new(),
            navigated: Vec::new(),
            flows: Vec::new(),
            next_flows: VecDeque::new(),
            permitted: Vec::new(),
            gives_up: false,
            forgets_permits: false,
            flow_delay: None,
            page_delay: None,
            close_delay: None,
            busy_until: HashMap::new(),
            refused_busy: Vec::new(),
            closing: 0,
            not_starting: 0,
            failing: false,
            failed: Vec::new(),
            stalled: false,
            stalled_asks: 0,
            worn: HashSet::new(),
            unlinked: HashSet::new(),
            adds: HashMap::new(),
            in_browser: HashMap::new(),
            on_flow: None,
            exported: Vec::new(),
            imported: Vec::new(),
            selftested: Vec::new(),
            selftest: None,
            healthy: true,
            contract: kage_browser::contract::CONTRACT_VERSION.to_owned(),
        }));
        let server = MockServer::start().await;
        Mock::given(any())
            .respond_with(SidecarResponder {
                engine,
                state: Arc::clone(&state),
            })
            .mount(&server)
            .await;
        Self { server, state }
    }

    pub fn url(&self) -> String {
        self.server.uri()
    }

    /// Reads or changes what the mock holds.
    pub fn with<T>(&self, change: impl FnOnce(&mut SidecarState) -> T) -> T {
        change(&mut self.state.lock().unwrap())
    }
}

// --- Lab ---------------------------------------------------------------------

/// A cookie as the contract writes it.
pub fn cookie(name: &str, value: &str) -> Value {
    json!({
        "domain": SITE,
        "host_only": true,
        "path": "/",
        "name": name,
        "value": value,
        "secure": false,
        "http_only": true,
        "same_site": "lax",
        "expires_at": "2031-01-01T00:00:00Z",
    })
}

/// The domain rules the lab's tests share: the `fast` pace, whatever the
/// hour of the machine's clock.
pub const FAST: &str = "defaults: { pacing: fast, active_hours: ignore }\ndomains: {}\n";

/// See the module documentation.
pub struct Lab {
    pub db: TestDb,
    pub provider: Arc<ListProvider>,
    pub pool: Arc<Pool>,
    pub alerts: Arc<MemoryAlertSink>,
    pub chromium: MockSidecar,
    pub firefox: MockSidecar,
    /// The provider's proxies, in the order their personas were made.
    pub proxies: Vec<TestProxy>,
    pub personas: Vec<Persona>,
    pub forwarder: Arc<Forwarder>,
    pub tokens: Tokens,
    pub manager: Arc<PersonaManager>,
    pub backend: Arc<StoreBackend>,
    pub scheduler: Arc<Scheduler>,
    pub verdicts: Arc<Verdicts>,
    pub gate: Arc<SchedulerGate>,
    pub pipeline: Pipeline,
    pub policies: Arc<PolicyStore>,
    /// The site every provider proxy reaches as [`SITE`], port 80.
    pub site: MockServer,
    pub config: Config,
    /// The host's lookups under `security.resolve_on_host`.
    pub names: Arc<LabNames>,
    stops: Vec<oneshot::Sender<()>>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
    policy_dir: TempDir,
    _volume: TempDir,
}

fn millis(count: u64) -> HumanDuration {
    HumanDuration::new(Duration::from_millis(count))
}

impl Lab {
    /// A lab with `personas` personas of chromium at `major` (149 has an
    /// http path, 155 has none) under the domain rules `domains`.
    pub async fn start(personas: usize, major: u32, domains: &str) -> Self {
        // Boxed: the lab's start holds the whole configuration across its
        // awaits, and a test's own future stays small.
        Box::pin(Self::start_with(personas, major, domains, |_| {})).await
    }

    /// The same, with `change` applied to the configuration.
    pub async fn start_with(
        personas: usize,
        major: u32,
        domains: &str,
        change: impl FnOnce(&mut Config),
    ) -> Self {
        let most = kage_browser::MAX_ANSWER_BYTES;
        Box::pin(Self::start_reading(most, personas, major, domains, change)).await
    }

    /// The same, whose sidecars are read at most `most` bytes of an answer.
    pub async fn start_reading(
        most: usize,
        personas: usize,
        major: u32,
        domains: &str,
        change: impl FnOnce(&mut Config),
    ) -> Self {
        let db = TestDb::migrated().await;
        let store = db.store.clone();
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        let alerts = Arc::new(MemoryAlertSink::new());
        let sink: Arc<dyn AlertSink> = alerts.clone();
        let provider = Arc::new(ListProvider::default());
        let pool = Arc::new(Pool::new(PoolParts {
            store: store.clone(),
            provider: Some(provider.clone()),
            cipher: CredentialCipher::new(&[0x0f; 32]),
            rules: PoolRules::default(),
            missing_syncs: 1,
            alerts: sink.clone(),
            clock: Arc::clone(&clock),
            seed: Seed::from_u64(7),
        }));
        let chromium = MockSidecar::start(Engine::Chromium, u64::from(major)).await;
        let firefox = MockSidecar::start(Engine::Firefox, 156).await;
        let volume = tempfile::tempdir().unwrap();
        let policy_dir = tempfile::tempdir().unwrap();
        let policies = policies(policy_dir.path(), domains, Arc::clone(&alerts));

        let mut config = super::config(&[]);
        config.personas.warmup.enabled = false;
        // Every persona is chromium on Linux: the engine a test scripts.
        config.personas.mix = vec![kage_core::persona::mix::MixEntry {
            engine: Engine::Chromium,
            os: kage_core::domain::ClaimedOs::Linux,
            weight: 1,
        }];
        config.sidecar.chromium_url = chromium.url();
        config.sidecar.firefox_url = firefox.url();
        config.engines.chromium.browser_major = Some(major);
        config.engines.firefox.browser_major = Some(156);
        config.personas.dir = volume.path().to_path_buf();
        config.scheduler.retry_pause = kage_core::config::PauseConfig {
            min: millis(50),
            median: millis(100),
            p95: millis(200),
        };
        config.scheduler.visit_start_spacing = kage_core::config::PauseConfig {
            min: millis(10),
            median: millis(20),
            p95: millis(40),
        };
        change(&mut config);

        // The forwarder, in front of whatever proxy the pool holds for a
        // persona.
        let key = config.secrets.master_key_bytes().unwrap();
        let routes: Arc<dyn Routes> = Arc::new(
            PoolRoutes::new(store.clone(), Arc::clone(&pool))
                .with_plain_exit(config.egress.plain_exit()),
        );
        // Under `security.resolve_on_host` the host's lookups are the lab's.
        let names = Arc::new(LabNames {
            listed: config.egress.private_names().to_vec(),
            ..LabNames::default()
        });
        let mut settings = ForwarderSettings::from_config(&config);
        if config.security.resolve_on_host {
            settings.resolver = Arc::<LabNames>::clone(&names);
        }
        let (forwarder, listener) = Forwarder::bind(
            "127.0.0.1:0".parse().unwrap(),
            settings,
            Tokens::new(&key),
            routes,
        )
        .await
        .unwrap();
        let mut stops = Vec::new();
        let mut tasks = Vec::new();
        let (stop, stopped) = oneshot::channel::<()>();
        stops.push(stop);
        tasks.push(tokio::spawn(Arc::clone(&forwarder).serve(
            listener,
            async move {
                let _ = stopped.await;
            },
        )));

        let mut factory = ClientFactory::new(
            HttpSettings::from_config(&config.http),
            Arc::new(StoreCookies::new(store.clone())),
        );
        if config.security.resolve_on_host {
            factory = factory.with_resolver(Arc::<LabNames>::clone(&names));
        }
        let http = Arc::new(factory);
        let egress: Arc<dyn Egress> = Arc::new(forwarder.egress());
        let manager = Arc::new(
            PersonaManager::new(PersonaParts {
                store: store.clone(),
                pool: Arc::clone(&pool),
                sidecars: Sidecars::from_config(&config)
                    .unwrap()
                    .with_answer_limit(most),
                http,
                alerts: sink.clone(),
                config: config.clone(),
                echo_trust_anchor: None,
            })
            .unwrap()
            .with_egress(egress),
        );

        let backend = Arc::new(
            StoreBackend::new(store.clone(), Arc::clone(&pool), config.engines)
                .with_mix(config.persona_mix()),
        );
        let stored: Arc<dyn Backend> = backend.clone();
        let scheduler = Scheduler::new(
            planner_rules(&config),
            Seed::from_u64(11),
            Arc::clone(&stored),
            Arc::clone(&clock),
        );
        let verdicts = Arc::new(Verdicts::new(
            stored,
            Arc::clone(&policies),
            cooldown_rules(&config),
            config.scheduler.breaker_max_pause.get(),
            config.scheduler.breaker_trial_timeout.get(),
            sink,
            Arc::clone(&clock),
        ));
        let gate = Arc::new(SchedulerGate::new(
            Arc::clone(&scheduler),
            Arc::clone(&verdicts),
            Some(Arc::clone(forwarder.meter())),
        ));
        let as_gate: Arc<dyn BrowserGate> = gate.clone();
        assert!(manager.set_gate(as_gate));
        let executor: Arc<dyn AttemptExecutor> = Arc::new(
            PathExecutor::new(
                Arc::clone(&manager),
                Arc::clone(&verdicts),
                &config,
                Some(Arc::clone(forwarder.meter())),
            )
            .with_plain(forwarder.egress())
            .with_denials(Arc::clone(forwarder.denials())),
        );
        let pipeline = Pipeline::new(
            Arc::clone(&scheduler),
            executor,
            Arc::clone(&verdicts),
            PipelineSettings::from_config(&config),
        );
        let (stop, stopped) = oneshot::channel::<()>();
        stops.push(stop);
        tasks.push(tokio::spawn(Arc::clone(&scheduler).run(async move {
            let _ = stopped.await;
        })));

        let mut lab = Self {
            db,
            provider,
            pool,
            alerts,
            chromium,
            firefox,
            proxies: Vec::new(),
            personas: Vec::new(),
            tokens: Tokens::new(&key),
            forwarder,
            manager,
            backend,
            scheduler,
            verdicts,
            gate,
            pipeline,
            policies,
            site: MockServer::start().await,
            config,
            names,
            stops,
            tasks,
            policy_dir,
            _volume: volume,
        };
        for _ in 0..personas {
            lab.add_persona().await;
        }
        lab
    }

    /// Lets no statement of this store run longer than 2 s, as
    /// `kage serve` lets none run longer than 30 s (F365).
    pub async fn limit_statements(&self) {
        self.limit("statement_timeout = '2s'").await;
    }

    /// Lets no statement of this store wait longer than a second for a
    /// lock, as an operator's own `lock_timeout` does.
    pub async fn limit_lock_waits(&self) {
        self.limit("lock_timeout = '1s'").await;
    }

    /// Sets what Postgres holds the store's connections to.
    async fn limit(&self, setting: &'static str) {
        let pool = self.db.store.pool();
        // For what connects from now on, then for what is connected.
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER DATABASE postgres SET {setting}"
        )))
        .execute(pool)
        .await
        .unwrap();
        let mut connected = Vec::new();
        for _ in 0..pool.options().get_max_connections() {
            let mut connection = pool.acquire().await.unwrap();
            sqlx::query(sqlx::AssertSqlSafe(format!("SET {setting}")))
                .execute(&mut *connection)
                .await
                .unwrap();
            connected.push(connection);
        }
    }

    pub fn store(&self) -> &Store {
        &self.db.store
    }

    /// The directory of the policies in force.
    pub fn policy_dir(&self) -> &std::path::Path {
        self.policy_dir.path()
    }

    /// Opens the breaker of `domain` an hour ago with a pause of half an
    /// hour: it is half open now, and the next request for it is its trial.
    pub async fn half_open(&self, domain: &str) {
        let rules = BreakerRules {
            threshold: 1,
            pause: Duration::from_mins(30),
            max_pause: Duration::from_hours(6),
            trial_timeout: Duration::from_mins(10),
        };
        let opened = Timestamp::now() - jiff::SignedDuration::from_hours(1);
        self.backend
            .breaker_block(domain, &rules, opened)
            .await
            .unwrap();
    }

    pub fn now(&self) -> Timestamp {
        self.pool.clock().now()
    }

    /// A probe of a proxy that answered from an address of its own.
    pub async fn probe_ok(&self, proxy: ProxyId, number: u8) -> Proxy {
        let at = self.now();
        let ip = IpAddr::V4(Ipv4Addr::new(198, 51, number, 10));
        self.pool
            .record_probe(
                proxy,
                &ProbeReport {
                    at,
                    exit: Ok(ExitObservation {
                        ip,
                        latency_ms: 120,
                        connect_ms: Some(40),
                        tls_ms: Some(60),
                    }),
                    leak: Some(false),
                    geo: Some(GeoRecord {
                        country: "DE".parse().unwrap(),
                        city: Some("Berlin".to_owned()),
                        region: None,
                        asn: Some(format!("AS{}", 64_500 + u32::from(number))),
                        org: Some("Example Broadband".to_owned()),
                        timezone: Some("Europe/Berlin".to_owned()),
                        loc: Some("52.5200,13.4050".to_owned()),
                        ip,
                        checked_at: at,
                    }),
                },
            )
            .await
            .unwrap()
            .expect("the proxy exists")
    }

    /// One more provider proxy that reaches the site, healthy, and the
    /// persona generated for it.
    pub async fn add_persona(&mut self) -> Persona {
        let listed = self.add_proxy().await;
        self.make_persona(listed).await
    }

    /// One more provider proxy that reaches the site, not probed yet: it has
    /// no persona.
    pub async fn add_proxy(&mut self) -> ProxyId {
        let proxy = TestProxy::start().await;
        proxy.route(&format!("{SITE}:80"), *self.site.address());
        let provider_ref = self.provider.add("DE", &proxy);
        self.pool.reconcile().await.unwrap();
        let listed = self
            .pool
            .live()
            .await
            .unwrap()
            .into_iter()
            .find(|proxy| proxy.provider_ref == provider_ref)
            .expect("the pool adopted the proxy");
        self.proxies.push(proxy);
        listed.id
    }

    /// The persona of the proxy added last, once a probe of it passed.
    pub async fn make_persona(&mut self, proxy: ProxyId) -> Persona {
        let number = u8::try_from(self.proxies.len() - 1).unwrap();
        let healthy = self.probe_ok(proxy, number).await;
        let persona = self
            .manager
            .ensure(healthy.id)
            .await
            .unwrap()
            .expect("a persona was generated");
        self.personas.push(persona.clone());
        persona
    }

    /// The provider proxy of a persona.
    pub fn proxy_of(&self, persona: &Persona) -> &TestProxy {
        let index = self
            .personas
            .iter()
            .position(|known| known.id == persona.id)
            .expect("a persona of this lab");
        &self.proxies[index]
    }

    /// A URL of the site.
    pub fn url(path: &str) -> Url {
        Url::parse(&format!("http://{SITE}{path}")).unwrap()
    }

    /// The requests the site received for a path, in order.
    pub async fn received(&self, path: &str) -> Vec<Request> {
        self.site
            .received_requests()
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|request| request.url.path() == path)
            .collect()
    }

    /// Stops the scheduler and the forwarder.
    pub async fn shut_down(&mut self) {
        for stop in self.stops.drain(..) {
            let _ = stop.send(());
        }
        for task in self.tasks.drain(..) {
            let _ = task.await;
        }
    }
}
