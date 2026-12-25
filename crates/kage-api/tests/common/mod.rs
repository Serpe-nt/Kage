//! What the API's integration tests share: the API over the scheduler's
//! own lab.
//!
//! [`Api`] is the router of `kage serve` over everything real that can run
//! on one machine: Postgres, the pool with a list provider, the persona
//! manager, the forwarder, the scheduler, the real attempt executor and
//! the pipeline, mock sidecars that answer the contract, and a site behind
//! the provider's proxies (`kage-scheduler/tests/common/lab.rs`). Requests
//! are sent to the router directly; the tests of the listener's own limits
//! bind a socket.
//!
//! Nothing leaves the machine: the proxy health check reads its echo from
//! the lab's site through the provider's proxies ([`ECHO_PATH`]) and the
//! host's own address from a server of this harness.

// Each test binary uses a different subset of these helpers.
#![allow(
    dead_code,
    unreachable_pub,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::missing_panics_doc,
    clippy::must_use_candidate
)]

mod contract;
#[path = "../../../kage-scheduler/tests/common/mod.rs"]
pub mod sched;

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{HeaderMap, Method, Request, StatusCode};
use bytes::Bytes;
use http_body_util::BodyExt;
use jiff::Timestamp;
use kage_api::keys::{NewKey, mint};
use kage_api::serve::{ServeSettings, serve};
use kage_api::{ApiParts, ApiState, DirectTransport, EngineParts, Transport};
use kage_core::alert::AlertSink;
use kage_core::config::Config;
use kage_core::domain::{KeyLimits, Scope};
use kage_core::ids::ApiKeyId;
use kage_core::schedule::budget::BudgetRules;
use kage_proxy::HealthChecker;
use kage_scheduler::{Bandwidth, Ledger, StoreArchive, StoreLedger};
use kage_store::ArtifactStore;
use serde_json::Value;
use sqlx::{Connection, PgConnection};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{oneshot, watch};
use tower::ServiceExt;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

pub use sched::lab::{Lab, SITE};

/// Where the proxy health check reads a proxy's exit address: a path of
/// the lab's site, which answers 404 until a test serves it.
pub const ECHO_PATH: &str = "/health/ip";

/// The address the host's own echo answers with.
pub const HOST_ADDRESS: &str = "203.0.113.9";

/// The test's side of [`hold_back`].
pub struct Held {
    asked: oneshot::Receiver<()>,
    go: std::sync::mpsc::Sender<()>,
}

impl Held {
    /// Waits until the mock was asked.
    pub async fn asked(&mut self) {
        (&mut self.asked).await.unwrap();
    }

    /// Lets the mock answer.
    pub fn go(self) {
        self.go.send(()).unwrap();
    }
}

/// Something a mock runs before it answers, on its own thread: it says that
/// it was asked, and answers when the test lets it.
pub fn hold_back() -> (impl FnOnce() + Send + 'static, Held) {
    let (say, asked) = oneshot::channel();
    let (go, wait) = std::sync::mpsc::channel();
    let hold = move || {
        let _ = say.send(());
        let _ = wait.recv();
    };
    (hold, Held { asked, go })
}

/// Waits out the last two minutes of a UTC day: a test of a key's daily
/// page budget then runs within one day, and the budget does not come
/// back halfway through it (gate runs at 23:59:54 and 23:59:57 UTC saw
/// it). Two minutes are more than the 30 s waits such a test makes
/// between its job's start and its last look at the budget.
pub async fn clear_of_midnight() {
    let now = Timestamp::now();
    let midnight = kage_core::persona::place::next_local_midnight(now, "UTC")
        + jiff::SignedDuration::from_secs(1);
    let left = midnight - now;
    if left < jiff::SignedDuration::from_mins(2) {
        tokio::time::sleep(Duration::try_from(left).unwrap()).await;
    }
}

/// Limits no test runs into by accident.
pub const ROOMY: KeyLimits = KeyLimits {
    requests_per_minute: 10_000,
    max_concurrent: 100,
    daily_page_budget: None,
};

/// What the API answered.
#[derive(Debug, Clone)]
pub struct Reply {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Bytes,
}

impl Reply {
    /// The body as JSON.
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|error| {
            panic!(
                "the body is not JSON ({error}): {}",
                String::from_utf8_lossy(&self.body)
            )
        })
    }

    /// The `code` of a problem document.
    pub fn code(&self) -> String {
        let json = self.json();
        json["code"]
            .as_str()
            .unwrap_or_else(|| panic!("no code in {json}"))
            .to_owned()
    }

    /// A header's value.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|value| value.to_str().ok())
    }

    /// Checks that the answer is a problem document with this status and
    /// code, and returns it.
    #[track_caller]
    pub fn problem(&self, status: StatusCode, code: &str) -> Value {
        assert_eq!(
            self.status,
            status,
            "{}",
            String::from_utf8_lossy(&self.body)
        );
        assert_eq!(
            self.header("content-type"),
            Some("application/problem+json")
        );
        let json = self.json();
        assert_eq!(json["code"], code, "{json}");
        assert_eq!(json["status"], status.as_u16(), "{json}");
        assert_eq!(json["type"], format!("urn:kage:problem:{code}"), "{json}");
        // Every problem names the request it answers.
        assert_eq!(
            json["request_id"].as_str(),
            self.header("x-request-id"),
            "{json}"
        );
        json
    }
}

/// A request with an optional key and an optional JSON body.
pub fn request(
    method: Method,
    path: &str,
    token: Option<&str>,
    body: Option<&Value>,
) -> Request<Body> {
    let mut request = Request::builder().method(method).uri(path);
    if let Some(token) = token {
        request = request.header(AUTHORIZATION, format!("Bearer {token}"));
    }
    let body = match body {
        Some(json) => {
            request = request.header(CONTENT_TYPE, "application/json");
            Body::from(serde_json::to_vec(json).unwrap())
        }
        None => Body::empty(),
    };
    request.body(body).unwrap()
}

/// Sends a request to a router and reads the whole answer.
pub async fn ask(router: &Router, request: Request<Body>) -> Reply {
    let (method, path) = (request.method().clone(), request.uri().path().to_owned());
    let response = router.clone().oneshot(request).await.unwrap();
    let (parts, body) = response.into_parts();
    let body = body.collect().await.unwrap().to_bytes();
    contract::holds(&method, &path, parts.status, &body);
    Reply {
        status: parts.status,
        headers: parts.headers,
        body,
    }
}

/// The API behind a socket of this machine, with the limits of the
/// configuration: what `kage serve` runs.
pub struct Served {
    pub addr: SocketAddr,
    stop: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl Served {
    /// Tells the listener to stop and waits until it has.
    pub async fn stop(mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        self.task.await.unwrap().unwrap();
    }

    /// Tells the listener to stop without waiting for it.
    pub fn signal_stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }

    /// Whether the listener has ended.
    pub fn is_finished(&self) -> bool {
        self.task.is_finished()
    }

    /// Opens a connection.
    pub async fn connect(&self) -> TcpStream {
        TcpStream::connect(self.addr).await.unwrap()
    }

    /// Sends `bytes` on a new connection and returns everything that
    /// comes back until the server closes it, or until `patience` is over.
    pub async fn exchange(&self, bytes: &[u8], patience: Duration) -> String {
        let mut stream = self.connect().await;
        stream.write_all(bytes).await.unwrap();
        read_all(&mut stream, patience).await
    }
}

/// Everything a connection sends until it is closed or `patience` is over.
pub async fn read_all(stream: &mut TcpStream, patience: Duration) -> String {
    let mut answer = Vec::new();
    let _ = tokio::time::timeout(patience, async {
        let mut chunk = [0_u8; 4096];
        loop {
            match stream.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(read) => answer.extend_from_slice(&chunk[..read]),
            }
        }
    })
    .await;
    String::from_utf8_lossy(&answer).into_owned()
}

/// What `kage serve` runs beside the API: the job worker and the webhook
/// sender of one server.
pub struct Background {
    stop: watch::Sender<bool>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl Background {
    /// The worker of `state`, and its webhook sender over `transport`.
    pub fn start(state: &ApiState, transport: Arc<dyn Transport>) -> Self {
        let (stop, stopped) = watch::channel(false);
        let wait = |mut stopped: watch::Receiver<bool>| async move {
            let _ = stopped.wait_for(|stop| *stop).await;
        };
        let sender = state.webhook_sender(transport).unwrap();
        let tasks = vec![
            tokio::spawn(kage_api::run_worker(state.clone(), wait(stopped.clone()))),
            tokio::spawn(sender.run(wait(stopped))),
        ];
        Self { stop, tasks }
    }

    /// Only the worker of `state`: its events stay queued.
    pub fn worker_only(state: &ApiState) -> Self {
        let (stop, mut stopped) = watch::channel(false);
        let tasks = vec![tokio::spawn(kage_api::run_worker(
            state.clone(),
            async move {
                let _ = stopped.wait_for(|stop| *stop).await;
            },
        ))];
        Self { stop, tasks }
    }

    /// Ends both where they are, as a server that is killed does.
    pub async fn kill(self) {
        for task in self.tasks {
            task.abort();
            let _ = task.await;
        }
    }

    /// Stops both the way a server stops them, and waits until they have.
    pub async fn stop(self) {
        let _ = self.stop.send(true);
        for task in self.tasks {
            let _ = task.await;
        }
    }
}

/// See the module documentation.
pub struct Api {
    pub lab: Lab,
    pub parts: ApiParts,
    pub state: ApiState,
    pub router: Router,
    pub artifacts: ArtifactStore,
    /// What the health check asks for the host's own address.
    pub host_echo: MockServer,
    _artifact_dir: TempDir,
}

impl Api {
    /// The API over a lab with `personas` chromium personas at `major`
    /// (149 has an http path, 155 has none) under the domain rules
    /// `domains`.
    pub async fn start(personas: usize, major: u32, domains: &str) -> Self {
        Self::start_with(personas, major, domains, |_| {}).await
    }

    /// The same, with `change` applied to the configuration.
    pub async fn start_with(
        personas: usize,
        major: u32,
        domains: &str,
        change: impl FnOnce(&mut Config),
    ) -> Self {
        // Boxed: the start holds the whole configuration across its awaits,
        // and a test's own future stays small.
        Box::pin(Self::build(personas, major, domains, change)).await
    }

    async fn build(
        personas: usize,
        major: u32,
        domains: &str,
        change: impl FnOnce(&mut Config),
    ) -> Self {
        let artifact_dir = tempfile::tempdir().unwrap();
        let dir = artifact_dir.path().to_path_buf();
        let host_echo = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/host"))
            .respond_with(ResponseTemplate::new(200).set_body_string(HOST_ADDRESS))
            .mount(&host_echo)
            .await;
        let host_ip_url = format!("{}/host", host_echo.uri());
        let lab = Lab::start_with(personas, major, domains, |config| {
            config.artifacts.dir = dir;
            let health = &mut config.proxies.health;
            health.echo_url = Some(format!("http://{SITE}{ECHO_PATH}"));
            health.confirm_url = None;
            health.geo_url = None;
            health.host_ip_url = Some(host_ip_url);
            health.timeout = kage_core::duration::HumanDuration::from_secs(3);
            change(config);
        })
        .await;
        let store = lab.db.store.clone();
        let artifacts = ArtifactStore::new(store.clone(), &lab.config.artifacts);
        let clock = Arc::clone(lab.pool.clock());
        let alerts: Arc<dyn AlertSink> = lab.alerts.clone();
        let ledger: Arc<dyn Ledger> =
            Arc::new(StoreLedger::new(store.clone(), Arc::clone(&lab.pool)));
        let bandwidth = Arc::new(Bandwidth::new(
            Arc::clone(lab.forwarder.meter()),
            ledger,
            BudgetRules {
                cap_bytes: lab.config.bandwidth.cap_bytes(),
                warn_at: lab.config.bandwidth.warn_at,
                hard_stop: lab.config.bandwidth.hard_stop,
            },
            alerts,
            Arc::clone(&clock),
        ));
        let health =
            Arc::new(HealthChecker::from_config(&lab.config, Arc::clone(&lab.pool)).unwrap());
        let parts = ApiParts {
            config: Arc::new(lab.config.clone()),
            store,
            artifacts: artifacts.clone(),
            policies: Arc::clone(&lab.policies),
            clock,
            engine: Some(EngineParts {
                pipeline: lab
                    .pipeline
                    .clone()
                    .with_archive(Arc::new(StoreArchive::new(artifacts.clone()))),
                personas: Arc::clone(&lab.manager),
                pool: Arc::clone(&lab.pool),
                health,
                bandwidth,
            }),
            metrics: None,
            names: Some(Arc::<sched::lab::LabNames>::clone(&lab.names)),
        };
        let state = ApiState::new(parts.clone()).unwrap();
        let router = kage_api::router(state.clone());
        Self {
            lab,
            parts,
            state,
            router,
            artifacts,
            host_echo,
            _artifact_dir: artifact_dir,
        }
    }

    /// Serves the API on a socket of this machine.
    pub async fn listen(&self) -> Served {
        self.listen_with(self.router.clone()).await
    }

    /// Serves a router on a socket of this machine, with the limits of
    /// the configuration.
    pub async fn listen_with(&self, router: Router) -> Served {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let settings = ServeSettings::from_config(&self.lab.config.server);
        let (stop, stopped) = oneshot::channel::<()>();
        let task = tokio::spawn(serve(listener, router, settings, async move {
            let _ = stopped.await;
        }));
        Served {
            addr,
            stop: Some(stop),
            task,
        }
    }

    /// The router of a server that starts again over the same services:
    /// what the API keeps in memory is new, what the store keeps is not.
    pub fn restarted(&self) -> Router {
        kage_api::router(self.restarted_state())
    }

    /// The state of a server that starts again over the same services: a
    /// worker of its own, with nothing in memory.
    pub fn restarted_state(&self) -> ApiState {
        ApiState::new(self.parts.clone()).unwrap()
    }

    /// Runs the job worker and the webhook sender of this server.
    pub fn work(&self) -> Background {
        Background::start(&self.state, Arc::new(DirectTransport::system()))
    }

    /// Asks for a job until `done` says so, and returns it as it was then.
    pub async fn job_until(&self, token: &str, id: &str, done: impl Fn(&Value) -> bool) -> Value {
        let mut seen = Value::Null;
        for _ in 0..600 {
            let reply = self.get(token, &format!("/v1/jobs/{id}")).await;
            assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.json());
            seen = reply.json();
            if done(&seen) {
                return seen;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the job did not get there in 30 s: {seen}");
    }

    /// Takes `table` from its writers, as an index build does, while the
    /// answer behind `held` is held back; lets the answer go, and gives the
    /// table back once a write has waited for it longer than any other
    /// statement may (`Lab::limit_statements`).
    pub async fn lock_through_answer(&self, held: Held, table: &str) {
        held.asked.await.unwrap();
        let mut holder = PgConnection::connect(&self.lab.db.url).await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "SET statement_timeout = 0; BEGIN; LOCK TABLE {table} IN SHARE MODE"
        )))
        .execute(&mut holder)
        .await
        .unwrap();
        held.go.send(()).unwrap();
        let mut outwaited = false;
        for _ in 0..1000 {
            outwaited = sqlx::query_scalar(
                "SELECT EXISTS (
                     SELECT 1 FROM pg_locks JOIN pg_stat_activity USING (pid)
                     WHERE NOT granted AND relation = $1::regclass
                       AND clock_timestamp() - query_start > interval '3 s')",
            )
            .bind(table)
            .fetch_one(&mut holder)
            .await
            .unwrap();
            if outwaited {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        sqlx::raw_sql("ROLLBACK")
            .execute(&mut holder)
            .await
            .unwrap();
        assert!(
            outwaited,
            "no write of `{table}` waited longer than the limit"
        );
    }

    /// Holds back the renewals of the jobs' leases: see [`Self::hold`].
    pub async fn hold_renewals(&self) {
        self.hold("UPDATE jobs SET lease_until%").await;
    }

    /// Holds back the updates of `jobs` that read like `statement` from now
    /// on, each for longer than a worker takes to stop, and returns once one
    /// is held. It has locked no row yet: every other write goes on.
    pub async fn hold(&self, statement: &str) {
        let pool = self.lab.db.store.pool();
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "CREATE FUNCTION held() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
                 IF current_query() LIKE '{statement}' THEN
                     PERFORM pg_sleep(60);
                 END IF; RETURN NULL; END $$;
             CREATE TRIGGER held BEFORE UPDATE ON jobs EXECUTE FUNCTION held();"
        )))
        .execute(pool)
        .await
        .unwrap();
        for _ in 0..600 {
            let held: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                 WHERE datname = current_database() AND wait_event = 'PgSleep')",
            )
            .fetch_one(pool)
            .await
            .unwrap();
            if held {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("nothing like `{statement}` was held");
    }

    /// Fails what [`Self::hold`] holds now.
    pub async fn fail_held(&self) {
        sqlx::query(
            "SELECT pg_cancel_backend(pid) FROM pg_stat_activity
             WHERE datname = current_database() AND wait_event = 'PgSleep'",
        )
        .execute(self.lab.db.store.pool())
        .await
        .unwrap();
    }

    /// Every item of a job, page by page.
    pub async fn job_items(&self, token: &str, id: &str) -> Vec<Value> {
        let mut items = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let path = match &cursor {
                Some(cursor) => format!("/v1/jobs/{id}/items?limit=200&cursor={cursor}"),
                None => format!("/v1/jobs/{id}/items?limit=200"),
            };
            let reply = self.get(token, &path).await;
            assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.json());
            let page = reply.json();
            items.extend(page["items"].as_array().cloned().unwrap_or_default());
            match page["next_cursor"].as_str() {
                Some(next) => cursor = Some(next.to_owned()),
                None => return items,
            }
        }
    }

    /// The router of a server with other parts.
    pub fn with_parts(&self, change: impl FnOnce(&mut ApiParts)) -> Router {
        let mut parts = self.parts.clone();
        change(&mut parts);
        kage_api::router(ApiState::new(parts).unwrap())
    }

    /// Makes a key with these scopes and roomy limits; returns its token.
    pub async fn key(&self, scopes: &[Scope]) -> String {
        self.key_with(scopes, ROOMY).await.1
    }

    /// Makes a key with these scopes and limits.
    pub async fn key_with(&self, scopes: &[Scope], limits: KeyLimits) -> (ApiKeyId, String) {
        let new = NewKey {
            name: format!("test-{}", uuid::Uuid::now_v7().simple()),
            scopes: scopes.iter().copied().collect::<BTreeSet<_>>(),
            limits,
        };
        let (key, token) = mint(&new, Timestamp::now()).unwrap();
        self.lab.db.store.api_keys().insert(&key).await.unwrap();
        (key.id, token.reveal().to_owned())
    }

    /// Sends a request to the router.
    pub async fn send(&self, request: Request<Body>) -> Reply {
        ask(&self.router, request).await
    }

    /// Sends a request with an optional key and an optional JSON body.
    pub async fn call(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: Option<&Value>,
    ) -> Reply {
        self.send(request(method, path, token, body)).await
    }

    pub async fn get(&self, token: &str, path: &str) -> Reply {
        self.call(Method::GET, path, Some(token), None).await
    }

    pub async fn post(&self, token: &str, path: &str, body: &Value) -> Reply {
        self.call(Method::POST, path, Some(token), Some(body)).await
    }

    pub async fn delete(&self, token: &str, path: &str) -> Reply {
        self.call(Method::DELETE, path, Some(token), None).await
    }

    /// A URL of the lab's site.
    pub fn url(path: &str) -> String {
        format!("http://{SITE}{path}")
    }

    /// Stops what the lab started.
    pub async fn shut_down(&mut self) {
        self.lab.shut_down().await;
    }
}
