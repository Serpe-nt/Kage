//! `kage proxy list|health|replace|egress` and the pool inside `kage serve`,
//! as the real binary against a Postgres container, a mock of the Webshare
//! API, a local echo and local proxies.

#![allow(clippy::unwrap_used, clippy::expect_used)]

// The mock Webshare API, the echo and the test proxy of kage-proxy's tests.
#[path = "../../kage-proxy/tests/common/mod.rs"]
mod common;

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output};
use std::time::{Duration, Instant};

use common::{
    Echo, GeoFixture, MASTER_KEY, MockWebshare, PROXY_PASS, PROXY_USER, TestDb, TestProxy,
    WEBSHARE_TOKEN, loopback,
};
use kage_core::domain::{ClaimedOs, Engine, Persona, PersonaState, Screen};
use kage_core::ids::{PersonaId, ProxyId};
use serde_json::Value;

const TOKEN: &str = "sidecar-token-77c1";

fn shipped_policies() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../policies")
}

/// The binary with an empty environment plus `env`.
fn kage(env: &[(String, String)]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_kage"));
    command.env_clear();
    // Coverage runs collect profiles from the child process through this.
    if let Some(profile) = std::env::var_os("LLVM_PROFILE_FILE") {
        command.env("LLVM_PROFILE_FILE", profile);
    }
    command.envs(env.iter().map(|(name, value)| (name, value)));
    command
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Runs the binary to its end without blocking the runtime that serves the
/// mock API, the echo and the proxies.
async fn run(env: &[(String, String)], arguments: &[&str]) -> Output {
    let mut command = kage(env);
    command.args(arguments);
    tokio::task::spawn_blocking(move || command.output().expect("cannot run the kage binary"))
        .await
        .unwrap()
}

/// Runs a command that must succeed and returns its stdout.
async fn ok(env: &[(String, String)], arguments: &[&str]) -> String {
    let output = run(env, arguments).await;
    assert!(
        output.status.success(),
        "kage {arguments:?} failed:\n{}\n{}",
        text(&output.stdout),
        text(&output.stderr)
    );
    text(&output.stdout)
}

/// Runs a command with `--json` and returns the document on its stdout.
async fn json(env: &[(String, String)], arguments: &[&str]) -> Value {
    let mut all = arguments.to_vec();
    all.push("--json");
    let stdout = ok(env, &all).await;
    let parsed = serde_json::from_str(&stdout);
    assert!(parsed.is_ok(), "stdout is not one JSON document:\n{stdout}");
    parsed.unwrap()
}

fn base_env(db: &TestDb) -> Vec<(String, String)> {
    [
        ("KAGE__DATABASE__URL", db.url.as_str()),
        ("KAGE__SIDECAR__TOKEN", TOKEN),
        ("KAGE__SECRETS__MASTER_KEY", MASTER_KEY),
        ("KAGE__POLICIES__DIR", shipped_policies().to_str().unwrap()),
        ("RUST_LOG", "warn"),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_owned(), value.to_owned()))
    .collect()
}

/// Points the health checks at the local echo.
fn echo_env(echo: &Echo) -> Vec<(String, String)> {
    vec![
        (
            "KAGE__PROXIES__HEALTH__ECHO_URL".to_owned(),
            echo.url("/ip"),
        ),
        (
            "KAGE__PROXIES__HEALTH__CONFIRM_URL".to_owned(),
            echo.url("/confirm"),
        ),
        (
            "KAGE__PROXIES__HEALTH__GEO_URL".to_owned(),
            echo.url("/json"),
        ),
        (
            "KAGE__PROXIES__HEALTH__HOST_IP_URL".to_owned(),
            echo.url("/host"),
        ),
        ("KAGE__PROXIES__HEALTH__TIMEOUT".to_owned(), "5s".to_owned()),
    ]
}

/// The number of rows in `table` that match `filter`. Both are written in
/// this file, never taken from outside.
async fn count(db: &TestDb, table: &str, filter: &str) -> i64 {
    let sql = format!("SELECT count(*) FROM {table} WHERE {filter}");
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .fetch_one(db.store.pool())
        .await
        .unwrap()
}

// One pool followed from empty to replaced: each step needs the one before.
#[allow(clippy::too_many_lines)]
#[tokio::test(flavor = "multi_thread")]
async fn the_proxy_commands_take_a_pool_from_empty_to_replaced() {
    let db = TestDb::migrated().await;
    let mock = MockWebshare::start().await;
    let echo = Echo::start().await;
    let first = TestProxy::with_exit(2).await;
    let second = TestProxy::with_exit(3).await;
    echo.set_geo(loopback(2), GeoFixture::berlin());
    echo.set_geo(loopback(3), GeoFixture::berlin());
    mock.with(|state| {
        state.add_local_proxy(&first, "DE");
        state.add_local_proxy(&second, "DE");
        // The provider finishes a replacement at the first status read.
        state.polls_to_complete = 0;
    });
    let mut env = base_env(&db);
    env.extend(echo_env(&echo));
    env.push((
        "KAGE__WEBSHARE__API_KEY".to_owned(),
        WEBSHARE_TOKEN.to_owned(),
    ));
    env.push(("KAGE__WEBSHARE__BASE_URL".to_owned(), mock.base_url()));
    env.push((
        "KAGE__PROXIES__REPLACEMENTS_PER_MONTH".to_owned(),
        "1".to_owned(),
    ));

    // Nothing is known before the first sync.
    let empty = json(&env, &["proxy", "list"]).await;
    assert_eq!(empty["proxies"], serde_json::json!([]));
    assert_eq!(empty["summary"]["live"], 0);
    assert!(empty["account"].is_null());
    mock.with(|state| assert_eq!(state.seen.len(), 0));

    // The sync adopts the provider's list.
    let synced = json(&env, &["proxy", "list", "--sync"]).await;
    let proxies = synced["proxies"].as_array().unwrap();
    assert_eq!(proxies.len(), 2);
    for proxy in proxies {
        assert_eq!(proxy["state"], "new");
        assert_eq!(proxy["provider"], "webshare");
        assert_eq!(proxy["country"], "DE");
        assert!(proxy["last_health"].is_null());
        // No credential, not even the user name, unless it is asked for.
        assert!(proxy.get("username").is_none() && proxy.get("password").is_none());
    }
    assert_eq!(synced["account"]["replacements_available"], 10);
    assert_eq!(synced["summary"]["replacements_per_month"], 1);
    let ids: Vec<String> = proxies
        .iter()
        .map(|proxy| proxy["id"].as_str().unwrap().to_owned())
        .collect();

    // Health: every proxy with latency, exit address and country.
    let health = json(&env, &["proxy", "health"]).await;
    let results = health["results"].as_array().unwrap();
    assert_eq!(results.len(), 2);
    for (result, exit) in results.iter().zip(["127.0.0.2", "127.0.0.3"]) {
        assert_eq!(result["verdict"], "ok");
        assert_eq!(result["state"], "healthy");
        assert_eq!(result["last_health"]["exit_ip"], exit);
        assert!(result["last_health"]["latency_ms"].as_u64().is_some());
        assert_eq!(result["last_health"]["leak_detected"], false);
        assert_eq!(result["observed_country"], "DE");
        assert_eq!(result["last_health"]["geo"]["timezone"], "Europe/Berlin");
        assert_eq!(result["asn"], "AS3320");
    }
    assert_eq!(health["host_address_known"], true);
    assert_eq!(health["summary"]["usable"], 2);

    // The same as tables, for a person.
    let table = ok(&env, &["proxy", "health", "--no-sync"]).await;
    let lines: Vec<&str> = table.lines().collect();
    assert!(lines[0].starts_with("ID "), "{table}");
    for column in ["RESULT", "LATENCY", "EXIT IP", "COUNTRY", "STATE"] {
        assert!(lines[0].contains(column), "{table}");
    }
    assert!(
        lines[1].contains("ok") && lines[1].contains("127.0.0.2"),
        "{table}"
    );
    assert!(
        lines[2].contains("healthy") && lines[2].contains("DE"),
        "{table}"
    );
    // How many answered and how many did not, then the pool, then the
    // provider and what it offers.
    assert_eq!(lines[3], "2 checked: 2 live, 0 dead", "{table}");
    assert!(
        lines[4].starts_with("pool: 2 live, 2 usable (2 healthy)"),
        "{table}"
    );
    assert_eq!(lines[5], "provider: webshare", "{table}");
    let listed = ok(&env, &["proxy", "list"]).await;
    assert!(
        listed.contains("CHECKED (UTC)") && !listed.contains("USERNAME"),
        "{listed}"
    );
    assert!(
        listed.contains("replacements this month: 0 of 1; egress: safe"),
        "{listed}"
    );
    assert!(
        !listed.contains(PROXY_USER) && !listed.contains(PROXY_PASS),
        "{listed}"
    );

    // The user name is shown only on request, and the request is audited.
    let revealed = json(&env, &["proxy", "list", "--reveal-username"]).await;
    for proxy in revealed["proxies"].as_array().unwrap() {
        assert_eq!(proxy["username"], PROXY_USER);
        assert!(proxy.get("password").is_none());
    }
    assert!(
        ok(&env, &["proxy", "list", "--reveal-username"])
            .await
            .contains("USERNAME")
    );
    assert_eq!(
        count(
            &db,
            "audit_events",
            "action = 'proxy.reveal_username' AND actor = 'cli'"
        )
        .await,
        2
    );
    // At rest it is ciphertext, like the password.
    let stored: Vec<(Vec<u8>, Vec<u8>)> = sqlx::query_as("SELECT username, password FROM proxies")
        .fetch_all(db.store.pool())
        .await
        .unwrap();
    for (username, password) in &stored {
        let holds = |bytes: &[u8], needle: &str| {
            bytes
                .windows(needle.len())
                .any(|window| window == needle.as_bytes())
        };
        assert!(!holds(username, PROXY_USER) && !holds(password, PROXY_PASS));
    }

    // Replace the first proxy: the provider does it, the new address is
    // adopted, and the command says so.
    let replaced = json(&env, &["proxy", "replace", &ids[0]]).await;
    assert_eq!(replaced["requested"], true);
    assert_eq!(replaced["finished"], true);
    assert_eq!(replaced["proxy"]["state"], "retired");
    assert_eq!(replaced["proxy"]["replacement"]["reason"], "operator");
    assert_eq!(replaced["proxy"]["replacement"]["ticket"], "98315");
    assert!(
        replaced["message"]
            .as_str()
            .unwrap()
            .contains("the new address is in the pool")
    );
    assert_eq!(replaced["summary"]["replacements_this_month"], 1);
    mock.with(|state| {
        assert_eq!(state.count(Some("POST"), "/api/v3/proxy/replace/"), 1);
        assert_eq!(state.replacements_used, 1);
    });
    let all = json(&env, &["proxy", "list", "--all"]).await;
    let states: Vec<&str> = all["proxies"]
        .as_array()
        .unwrap()
        .iter()
        .map(|proxy| proxy["state"].as_str().unwrap())
        .collect();
    assert_eq!(states, ["retired", "healthy", "new"]);
    // The retired one is not probed, and the command says so.
    let refused = run(&env, &["proxy", "health", "--no-sync", "--id", &ids[0]]).await;
    assert_eq!(refused.status.code(), Some(1));
    let said = format!("proxy {} is retired", ids[0]);
    assert!(
        text(&refused.stderr).contains(&said),
        "{}",
        text(&refused.stderr)
    );
    assert_eq!(
        json(&env, &["proxy", "list"]).await["proxies"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let retired = json(&env, &["proxy", "list", "--state", "retired"]).await;
    assert_eq!(retired["proxies"][0]["id"], ids[0].as_str());

    // The budget of one is spent: the next request is refused, nothing is
    // sent to the provider, and the command fails.
    let refused = run(&env, &["proxy", "replace", &ids[1]]).await;
    assert_eq!(refused.status.code(), Some(1));
    assert!(
        text(&refused.stdout)
            .contains("refused: this month's replacement budget is used up (1 of 1)"),
        "{}",
        text(&refused.stdout)
    );
    assert!(text(&refused.stderr).contains("the proxy was not replaced"));
    mock.with(|state| assert_eq!(state.count(Some("POST"), "/api/v3/proxy/replace/"), 1));
    assert_eq!(
        count(
            &db,
            "audit_events",
            "action = 'proxy.replace' AND outcome = 'denied'"
        )
        .await,
        1
    );
    assert_eq!(
        count(
            &db,
            "audit_events",
            "action = 'proxy.replace' AND outcome = 'success'"
        )
        .await,
        1
    );
    // The refusal is an alert, stored for the operator.
    assert_eq!(
        count(
            &db,
            "health_events",
            "kind = 'replacement_budget_exhausted' AND subject_kind = 'proxy'"
        )
        .await,
        1
    );
    // A proxy that does not exist.
    let unknown = run(
        &env,
        &["proxy", "replace", "0199c2f0-0000-7000-8000-000000000001"],
    )
    .await;
    assert_eq!(unknown.status.code(), Some(1));
    assert!(text(&unknown.stderr).contains("there is no proxy 0199c2f0"));

    // The second proxy starts leaving through the host's own address.
    assert_eq!(
        json(&env, &["proxy", "egress"]).await["egress_unsafe"],
        false
    );
    second.set_exit(loopback(1));
    let leaking = ok(&env, &["proxy", "health", "--no-sync", "--id", &ids[1]]).await;
    assert!(
        leaking.contains("LEAK") && leaking.contains("backoff"),
        "{leaking}"
    );
    assert!(leaking.contains("egress: UNSAFE"), "{leaking}");
    let flag = ok(&env, &["proxy", "egress"]).await;
    assert!(
        flag.contains(&format!("leak on record: proxy {}", ids[1])),
        "{flag}"
    );
    assert!(flag.contains("egress: UNSAFE"), "{flag}");
    assert_eq!(
        count(
            &db,
            "health_events",
            "kind = 'egress_unsafe' AND severity = 'critical'"
        )
        .await,
        1
    );
    // The operator fixes the cause and clears the flag.
    second.set_exit(loopback(3));
    let cleared = json(&env, &["proxy", "egress", "--clear"]).await;
    assert_eq!(cleared["egress_unsafe"], false);
    assert_eq!(cleared["cleared"], serde_json::json!([ids[1]]));
    assert!(
        ok(&env, &["proxy", "egress"])
            .await
            .contains("egress: safe")
    );
    assert_eq!(
        count(&db, "audit_events", "action = 'proxy.egress_clear'").await,
        1
    );
    // And the proxy is healthy again at its next check.
    let back = json(&env, &["proxy", "health", "--no-sync", "--id", &ids[1]]).await;
    assert_eq!(back["results"][0]["state"], "healthy");

    // Nothing the commands printed or logged held the password.
    let last = run(&env, &["proxy", "list", "--all", "--reveal-username"]).await;
    assert!(!text(&last.stdout).contains(PROXY_PASS));
    assert!(!text(&last.stderr).contains(PROXY_PASS));
    // Every command that changed something is in the audit trail.
    for action in [
        "proxy.sync",
        "proxy.health",
        "proxy.replace",
        "proxy.egress_clear",
    ] {
        let filter = format!("action = '{action}' AND actor = 'cli'");
        assert!(count(&db, "audit_events", &filter).await >= 1, "{action}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_provider_the_commands_say_what_is_missing() {
    let db = TestDb::migrated().await;
    let env = base_env(&db);

    let listed = ok(&env, &["proxy", "list", "--sync"]).await;
    assert!(listed.contains("0 live, 0 usable (no proxies)"), "{listed}");
    let checked = ok(&env, &["proxy", "health"]).await;
    assert!(checked.contains("0 checked"), "{checked}");
    assert!(
        ok(&env, &["proxy", "egress"])
            .await
            .contains("egress: safe")
    );

    let replace = run(
        &env,
        &["proxy", "replace", "0199c2f0-0000-7000-8000-000000000001"],
    )
    .await;
    assert_eq!(replace.status.code(), Some(1));
    let stderr = text(&replace.stderr);
    assert!(
        stderr.contains("no proxy provider is configured"),
        "{stderr}"
    );
    assert!(stderr.contains("KAGE__WEBSHARE__API_KEY"), "{stderr}");

    // A proxy id that does not exist.
    let health = run(
        &env,
        &[
            "proxy",
            "health",
            "--id",
            "0199c2f0-0000-7000-8000-000000000001",
        ],
    )
    .await;
    assert_eq!(health.status.code(), Some(1));
    assert!(text(&health.stderr).contains("there is no proxy"));

    // An emulation profile this build does not ship is found before any
    // probe is sent.
    let mut wrong_profile = env.clone();
    wrong_profile.push((
        "KAGE__PROXIES__HEALTH__PROFILE".to_owned(),
        "chrome_1".to_owned(),
    ));
    let health = run(&wrong_profile, &["proxy", "health"]).await;
    assert_eq!(health.status.code(), Some(1));
    assert!(text(&health.stderr).contains("chrome_1"));

    // Tables of Kage's names that no `kage migrate` has made, as far as the
    // database tells (F588), and then a database that none has run on.
    let behind = TestDb::migrated().await;
    for (change, says) in [
        (
            "DELETE FROM _sqlx_migrations",
            "without the record of its migrations",
        ),
        (
            "DROP SCHEMA public CASCADE; CREATE SCHEMA public",
            "run `kage migrate`",
        ),
    ] {
        sqlx::raw_sql(change)
            .execute(behind.store.pool())
            .await
            .unwrap();
        let stale = run(&base_env(&behind), &["proxy", "list"]).await;
        assert_eq!(stale.status.code(), Some(1));
        assert!(
            text(&stale.stderr).contains(says),
            "{}",
            text(&stale.stderr)
        );
    }
}

/// A stored persona behind a proxy, as the server generates it on Linux.
fn persona(proxy: ProxyId, engine: Engine) -> Persona {
    let id = PersonaId::new();
    let (browser_major, user_agent, wreq_profile) = match engine {
        Engine::Firefox => (
            156,
            "Mozilla/5.0 (X11; Linux x86_64; rv:156.0) Gecko/20100101 Firefox/156.0",
            Some("firefox_156".to_owned()),
        ),
        // Browser-only: no profile fits Chrome 155.
        Engine::Chromium => (
            155,
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) \
             Chrome/155.0.0.0 Safari/537.36",
            None,
        ),
    };
    Persona {
        id,
        proxy_id: proxy,
        engine,
        claimed_os: ClaimedOs::Linux,
        browser_major,
        seed: kage_core::persona::seed_for(id),
        fingerprint: serde_json::json!({ "schema": 1 }),
        user_agent: user_agent.to_owned(),
        hardware_concurrency: 8,
        wreq_profile,
        country: Some("DE".parse().unwrap()),
        locale: "de-DE".to_owned(),
        languages: vec!["de-DE".to_owned(), "de".to_owned()],
        timezone: "Europe/Berlin".to_owned(),
        geolocation: None,
        screen: Screen {
            width: 1920,
            height: 1080,
            dpr: 1.0,
            color_depth: 24,
        },
        tables_version: kage_core::persona::TABLES_VERSION.to_owned(),
        profile_dir: kage_core::persona::profile_dir(engine, id),
        state: PersonaState::Active,
        cooling_reason: None,
        warmup_visits: 0,
        warmed_at: None,
        created_at: jiff::Timestamp::now(),
        retired_at: None,
        retire_reason: None,
        profile_archived_at: None,
        profile_archive: None,
        profile_deleted_at: None,
    }
}

/// F488: a probe by hand shows the echo the browser that lives behind the
/// proxy, as the server's probes do, and says where it could not.
#[tokio::test(flavor = "multi_thread")]
async fn a_probe_by_hand_presents_as_the_persona_behind_the_proxy() {
    let db = TestDb::migrated().await;
    let mock = MockWebshare::start().await;
    let echo = Echo::start().await;
    let mut proxies = Vec::new();
    for host in 2..=4 {
        let proxy = TestProxy::with_exit(host).await;
        echo.set_geo(loopback(host), GeoFixture::berlin());
        mock.with(|state| state.add_local_proxy(&proxy, "DE"));
        proxies.push(proxy);
    }
    let mut env = base_env(&db);
    env.extend(echo_env(&echo));
    env.push((
        "KAGE__WEBSHARE__API_KEY".to_owned(),
        WEBSHARE_TOKEN.to_owned(),
    ));
    env.push(("KAGE__WEBSHARE__BASE_URL".to_owned(), mock.base_url()));

    // Nobody lives there yet: the configured profile, and nothing to add.
    let table = ok(&env, &["proxy", "health"]).await;
    assert!(!table.contains("probed as"), "{table}");
    let agents = |from: usize| -> Vec<(std::net::IpAddr, String)> {
        echo.hits()[from..]
            .iter()
            .filter(|hit| hit.path != "/host")
            .map(|hit| {
                let agent = hit.headers["user-agent"].to_str().unwrap();
                (hit.peer, agent.to_owned())
            })
            .collect()
    };
    let first = agents(0);
    assert!(first.len() >= 3, "{first:?}");
    for (_, agent) in &first {
        assert!(agent.contains("Chrome/149."), "{agent}");
    }

    // A Firefox moves in behind the first, a browser-only Chrome behind the
    // second. The rows are matched by the exit the probes found.
    let listed = json(&env, &["proxy", "list"]).await;
    let behind = |host: u8| -> ProxyId {
        listed["proxies"]
            .as_array()
            .unwrap()
            .iter()
            .find(|proxy| proxy["last_health"]["exit_ip"] == loopback(host).to_string())
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap()
    };
    let firefox = persona(behind(2), Engine::Firefox);
    let chrome = persona(behind(3), Engine::Chromium);
    for stored in [&firefox, &chrome] {
        db.store.personas().insert(stored).await.unwrap();
    }

    let before = echo.hits().len();
    let health = json(&env, &["proxy", "health", "--no-sync"]).await;
    let mut seen = std::collections::BTreeSet::new();
    for (peer, agent) in agents(before) {
        if peer == loopback(2) {
            assert_eq!(agent, firefox.user_agent);
        } else {
            assert!(agent.contains("Chrome/149."), "{peer}: {agent}");
        }
        seen.insert(peer);
    }
    assert_eq!(seen.len(), 3, "{seen:?}");
    for result in health["results"].as_array().unwrap() {
        assert_eq!(result["verdict"], "ok", "{result}");
        let of_firefox = result["id"] == firefox.proxy_id.to_string();
        assert_eq!(
            result["probed_as"],
            if of_firefox { "persona" } else { "profile" },
            "{result}"
        );
    }

    let table = ok(&env, &["proxy", "health", "--no-sync"]).await;
    assert!(
        table.contains("1 probed as chrome_149, not as the persona behind the proxy"),
        "{table}"
    );
}

/// A `kage serve` that is killed when the test ends, pass or fail.
struct Server {
    child: Child,
    env: Vec<(String, String)>,
    address: String,
    /// What it printed, on either stream.
    printed: tempfile::NamedTempFile,
    /// Whether it was started again because a port was taken.
    again: bool,
}

impl Server {
    /// Starts the server on ports that were free a moment ago.
    fn start(env: &[(String, String)]) -> Self {
        let address = format!("127.0.0.1:{}", free_port());
        let printed = tempfile::NamedTempFile::new().unwrap();
        let child = kage(env)
            .env(
                "KAGE__FORWARDER__BIND",
                format!("127.0.0.1:{}", free_port()),
            )
            .args(["serve", "--bind", &address])
            .stdout(printed.as_file().try_clone().unwrap())
            .stderr(printed.as_file().try_clone().unwrap())
            .spawn()
            .unwrap();
        Self {
            child,
            env: env.to_vec(),
            address,
            printed,
            again: false,
        }
    }

    /// The last lines it printed.
    fn last_lines(&self) -> String {
        let printed = text(&std::fs::read(self.printed.path()).unwrap());
        let lines: Vec<&str> = printed.lines().collect();
        lines[lines.len().saturating_sub(20)..].join("\n")
    }

    /// Fails the test at once if the server has ended, with what it said.
    /// Something else may have taken a port since it was seen free: then the
    /// server is started once more, on others.
    fn must_run(&mut self) {
        let Some(status) = self.child.try_wait().unwrap() else {
            return;
        };
        let said = self.last_lines();
        let taken = said.contains("failed to bind") || said.contains("cannot bind the forwarder");
        assert!(
            taken && !self.again,
            "kage serve ended by itself ({status}):\n{said}"
        );
        let env = std::mem::take(&mut self.env);
        *self = Self::start(&env);
        self.again = true;
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_server_syncs_the_pool_and_checks_its_health_by_itself() {
    let db = TestDb::migrated().await;
    let echo = Echo::start().await;
    let proxy = TestProxy::with_exit(2).await;
    echo.set_geo(loopback(2), GeoFixture::vienna());
    let dir = tempfile::TempDir::new().unwrap();
    let mut env = base_env(&db);
    env.extend(echo_env(&echo));
    // A static list: the provider is chosen by what is configured.
    env.push(("KAGE__PROXIES__STATIC_LIST".to_owned(), proxy.line("AT")));
    env.push((
        "KAGE__PROXIES__HEALTH__INTERVAL".to_owned(),
        "2s".to_owned(),
    ));
    env.push((
        "KAGE__PROXIES__HEALTH__STARTUP_SPREAD".to_owned(),
        "0s".to_owned(),
    ));
    env.push((
        "KAGE__ARTIFACTS__DIR".to_owned(),
        dir.path().join("artifacts").to_str().unwrap().to_owned(),
    ));
    let mut server = Server::start(&env);

    // The pool adopts the proxy and the first probe makes it healthy.
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        server.must_run();
        let state: Option<String> = sqlx::query_scalar("SELECT state FROM proxies")
            .fetch_optional(db.store.pool())
            .await
            .unwrap();
        if state.as_deref() == Some("healthy") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the proxy never became healthy; it is {state:?}; the server said:\n{}",
            server.last_lines()
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let (provider, country, asn, health): (String, String, String, Value) =
        sqlx::query_as("SELECT provider, country, asn, last_health FROM proxies")
            .fetch_one(db.store.pool())
            .await
            .unwrap();
    assert_eq!(provider, "static");
    assert_eq!(country, "AT");
    assert_eq!(asn, "AS8447");
    assert_eq!(health["exit_ip"], "127.0.0.2");
    assert_eq!(health["leak_detected"], false);
    assert_eq!(health["geo"]["timezone"], "Europe/Vienna");
    // Each event is written with what it records (F65); the test still
    // waits for them rather than for the state, so that it says which one
    // is missing if one ever is.
    for kind in ["proxy_added", "proxy_state_changed", "proxy_geo_observed"] {
        let filter = format!("kind = '{kind}'");
        let deadline = Instant::now() + Duration::from_secs(30);
        while count(&db, "health_events", &filter).await == 0 {
            server.must_run();
            assert!(Instant::now() < deadline, "no {kind} event");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(count(&db, "health_events", &filter).await, 1, "{kind}");
    }
    // The probes keep coming, every two seconds give or take a quarter.
    let probes = echo.count("/ip");
    let deadline = Instant::now() + Duration::from_secs(30);
    while echo.count("/ip") < probes + 2 {
        server.must_run();
        assert!(Instant::now() < deadline, "the proxy was not probed again");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    // The geo lookup was sent once, not with every probe.
    assert_eq!(echo.count("/json"), 1);

    // The server answers while the pool works, and a CLI command next to it
    // sees the same pool.
    let healthz = run(&[], &["healthcheck", "--addr", &server.address]).await;
    assert!(healthz.status.success());
    let listed = json(&env, &["proxy", "list"]).await;
    assert_eq!(listed["proxies"][0]["state"], "healthy");
    assert_eq!(listed["proxies"][0]["provider"], "static");
    // A declared list's entry: its country is a declaration, it carries a
    // persona; the provider lists only (ADR 0013).
    assert_eq!(listed["proxies"][0]["declared"], true);
    assert_eq!(listed["proxies"][0]["carries_persona"], true);
    assert_eq!(listed["proxies"][0]["plain_exit"], false);
    assert_eq!(listed["provider"]["kind"], "static");
    assert_eq!(
        listed["provider"]["unsupported"],
        serde_json::json!(["replacement", "replaced_log", "account", "stats"])
    );
    assert_eq!(listed["account"], Value::Null);

    // The list goes missing from the configuration. The proxy is still in
    // the pool, so the next server still checks it: a leak must not go
    // unseen because a provider is no longer configured.
    drop(server);
    env.retain(|(name, _)| name != "KAGE__PROXIES__STATIC_LIST");
    let probes = echo.count("/ip");
    let mut server = Server::start(&env);
    let deadline = Instant::now() + Duration::from_secs(60);
    while echo.count("/ip") < probes + 2 {
        server.must_run();
        assert!(
            Instant::now() < deadline,
            "the stored proxy was not probed without a provider"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let listed = json(&env, &["proxy", "list"]).await;
    assert_eq!(listed["proxies"][0]["state"], "healthy");
}

/// F68: under `egress.mode: direct` the pool is idle, and an operator's
/// `kage proxy health` and `kage proxy list --sync` say so instead of
/// probing or syncing it. What is stored is still listed.
#[tokio::test(flavor = "multi_thread")]
async fn under_direct_the_idle_pool_is_neither_probed_nor_synced() {
    let db = TestDb::migrated().await;
    let mut env = base_env(&db);
    env.push(("KAGE__EGRESS__MODE".to_owned(), "direct".to_owned()));
    env.push((
        "KAGE__PROXIES__STATIC_LIST".to_owned(),
        "198.51.100.10:8080:::DE\n".to_owned(),
    ));

    for command in [&["proxy", "health"][..], &["proxy", "list", "--sync"]] {
        let refused = run(&env, command).await;

        let said = String::from_utf8_lossy(&refused.stderr);
        assert!(!refused.status.success(), "{command:?}: {said}");
        assert!(
            said.contains("the pool is idle under egress.mode direct"),
            "{command:?}: {said}"
        );
    }
    assert_eq!(count(&db, "proxies", "provider = 'static'").await, 0);
    let listed = json(&env, &["proxy", "list"]).await;
    assert_eq!(listed["proxies"], serde_json::json!([]));
}

/// F72, F73: a declared list of proxies that take no login, cut to a fifth
/// in one edit. The sync believes it and says how many entries went, in the
/// table and in `--json`; nothing shows a login where there is none.
#[tokio::test(flavor = "multi_thread")]
async fn a_shorter_declared_list_says_what_went() {
    let db = TestDb::migrated().await;
    let dir = tempfile::TempDir::new().unwrap();
    let file = dir.path().join("proxies.txt");
    let entries: Vec<String> = (10..15)
        .map(|last| format!("198.51.100.{last}:8080:::AT\n"))
        .collect();
    std::fs::write(&file, entries.concat()).unwrap();
    let mut env = base_env(&db);
    env.push((
        "KAGE__PROXIES__STATIC_LIST_FILE".to_owned(),
        file.to_str().unwrap().to_owned(),
    ));

    let first = json(&env, &["proxy", "list", "--sync"]).await;
    assert_eq!(first["sync"]["added"], 5);
    assert_eq!(first["sync"]["gone"], 0);
    let shown = json(&env, &["proxy", "list", "--reveal-username"]).await;
    assert_eq!(shown["sync"], Value::Null);
    let revealed = shown["proxies"][0].as_object().unwrap();
    assert_eq!(revealed.get("username"), Some(&Value::Null));
    let table = ok(&env, &["proxy", "list", "--reveal-username"]).await;
    assert_eq!(table.matches("(no login)").count(), 5, "{table}");

    std::fs::write(&file, &entries[0]).unwrap();
    let table = ok(&env, &["proxy", "list", "--sync"]).await;
    assert!(
        table.contains(
            "synced: 1 listed, 0 added, 0 updated, 0 retired; 4 gone from the list, \
             retired once missing from proxies.missing_syncs syncs in a row"
        ),
        "{table}"
    );
    // The syncs in a row are the server's; a command that needs one retires
    // them itself.
    let mut at_once = env.clone();
    at_once.push(("KAGE__PROXIES__MISSING_SYNCS".to_owned(), "1".to_owned()));
    let last = json(&at_once, &["proxy", "list", "--sync"]).await;
    assert_eq!(last["sync"]["listed"], 1);
    assert_eq!(last["sync"]["gone"], 4);
    assert_eq!(last["sync"]["retired"], 4);
    assert_eq!(last["sync"]["suspect"], false);
    assert_eq!(last["proxies"].as_array().unwrap().len(), 1);

    // Half a login is an error that names the line and quotes nothing.
    std::fs::write(&file, "198.51.100.10:8080:hunter2\n").unwrap();
    let refused = run(&env, &["proxy", "list", "--sync"]).await;
    assert!(!refused.status.success());
    let said = [text(&refused.stdout), text(&refused.stderr)].concat();
    assert!(
        said.contains("line 1: a user name and a password go together"),
        "{said}"
    );
    assert!(!said.contains("hunter2"), "{said}");
}

/// F508: a list file cut to nothing is a declared list without an entry. Its
/// proxies are not a former provider's, so `kage proxy retire` offers none,
/// and the file is in force again once it is filled.
#[tokio::test(flavor = "multi_thread")]
async fn a_list_file_cut_to_nothing_ends_no_proxy() {
    let db = TestDb::migrated().await;
    let dir = tempfile::TempDir::new().unwrap();
    let file = dir.path().join("proxies.txt");
    let list = "198.51.100.10:8080:::AT\n198.51.100.11:8080:::AT\n";
    std::fs::write(&file, list).unwrap();
    let mut env = base_env(&db);
    env.push((
        "KAGE__PROXIES__STATIC_LIST_FILE".to_owned(),
        file.to_str().unwrap().to_owned(),
    ));
    json(&env, &["proxy", "list", "--sync"]).await;

    std::fs::write(&file, "").unwrap();
    let shown = json(&env, &["proxy", "retire"]).await;
    assert_eq!(shown["provider"], "static");
    assert_eq!(shown["proxies"], serde_json::json!([]));
    let left_out = shown["left_out"].as_str().unwrap();
    assert!(left_out.contains("left out: 2 proxies"), "{left_out}");
    let refused = run(&env, &["proxy", "retire", "--confirm", "2"]).await;
    assert_eq!(refused.status.code(), Some(1));
    let synced = json(&env, &["proxy", "list", "--sync"]).await;
    assert_eq!(synced["provider"]["kind"], "static");
    assert_eq!(synced["sync"]["listed"], 0);
    assert_eq!(synced["sync"]["suspect"], true);
    assert_eq!(count(&db, "proxies", "state <> 'retired'").await, 2);

    std::fs::write(&file, list).unwrap();
    let synced = json(&env, &["proxy", "list", "--sync"]).await;
    assert_eq!(synced["sync"]["listed"], 2);
    assert_eq!(synced["sync"]["gone"], 0);
    assert_eq!(synced["sync"]["added"], 0);
}

/// F508: a server that starts on an empty list file says so, and takes the
/// file's first entry at the next sync.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_started_on_an_empty_list_file_reads_it_again() {
    let db = TestDb::migrated().await;
    let echo = Echo::start().await;
    let proxy = TestProxy::with_exit(2).await;
    echo.set_geo(loopback(2), GeoFixture::vienna());
    let dir = tempfile::TempDir::new().unwrap();
    let file = dir.path().join("proxies.txt");
    std::fs::write(&file, "").unwrap();
    let mut env = base_env(&db);
    env.extend(echo_env(&echo));
    for (name, value) in [
        (
            "KAGE__PROXIES__STATIC_LIST_FILE",
            file.to_str().unwrap().to_owned(),
        ),
        ("KAGE__PROXIES__SYNC_INTERVAL", "1s".to_owned()),
        (
            "KAGE__ARTIFACTS__DIR",
            dir.path().join("artifacts").to_str().unwrap().to_owned(),
        ),
    ] {
        env.push((name.to_owned(), value));
    }
    let mut server = Server::start(&env);
    let deadline = Instant::now() + Duration::from_secs(60);
    while !server
        .last_lines()
        .contains("the declared proxy list names no proxy")
    {
        server.must_run();
        assert!(Instant::now() < deadline, "{}", server.last_lines());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    std::fs::write(&file, proxy.line("AT")).unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    while count(&db, "proxies", "provider = 'static'").await == 0 {
        server.must_run();
        assert!(Instant::now() < deadline, "{}", server.last_lines());
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// `kage proxy retire` counts the sites that lose the exit of their level 0
/// with a proxy: those whose own plain exit it is, and those whose scout its
/// persona is.
#[tokio::test(flavor = "multi_thread")]
async fn the_sites_a_retired_proxy_was_an_exit_of_are_counted_for_a_scout_too() {
    let db = TestDb::migrated().await;
    let mut declared = base_env(&db);
    declared.push((
        "KAGE__PROXIES__STATIC_LIST".to_owned(),
        "198.51.100.10:8080:::DE\n198.51.100.11:8080\n".to_owned(),
    ));
    let listed = json(&declared, &["proxy", "list", "--sync"]).await;
    let id_of = |host: &str| -> ProxyId {
        let proxies = listed["proxies"].as_array().unwrap();
        let found = proxies.iter().find(|proxy| proxy["host"] == host).unwrap();
        found["id"].as_str().unwrap().parse().unwrap()
    };
    let (carries, plain) = (id_of("198.51.100.10"), id_of("198.51.100.11"));
    let scout = persona(carries, Engine::Firefox);
    db.store.personas().insert(&scout).await.unwrap();
    let now = jiff::Timestamp::now();
    for site in ["one.example", "two.example"] {
        let scouts = db.store.site_scouts();
        scouts.set(site, scout.id, now).await.unwrap();
    }
    let exits = db.store.site_exits();
    exits.set("three.example", plain, now).await.unwrap();

    let env = base_env(&db);
    let shown = json(&env, &["proxy", "retire"]).await;
    let counted = |proxy: ProxyId| {
        let proxies = shown["proxies"].as_array().unwrap();
        let id = proxy.to_string();
        let found = proxies.iter().find(|one| one["id"] == id).unwrap();
        (found["plain_exit_of"].clone(), found["scout_of"].clone())
    };
    assert_eq!(counted(carries), (Value::from(0), Value::from(2)));
    assert_eq!(counted(plain), (Value::from(1), Value::from(0)));
    let table = ok(&env, &["proxy", "retire"]).await;
    assert!(table.contains("SCOUT OF (SITES)"), "{table}");
}

/// F343, F344: `kage proxy retire` shows what no list in force names and
/// changes nothing until it is told how many; it refuses what a list names,
/// and is careful with a list that is empty or cannot be read.
// One pool followed through every state of its list.
#[allow(clippy::too_many_lines)]
#[tokio::test(flavor = "multi_thread")]
async fn proxies_no_list_names_are_retired_on_the_operators_word_only() {
    let db = TestDb::migrated().await;
    let mock = MockWebshare::start().await;
    mock.with(|state| {
        state.add_proxies(5, "DE");
    });
    let mut declared = base_env(&db);
    declared.push((
        "KAGE__PROXIES__STATIC_LIST".to_owned(),
        "192.0.2.10:8080:u:hunter2:AT\n192.0.2.11:8080:u:hunter2:AT\n".to_owned(),
    ));
    json(&declared, &["proxy", "list", "--sync"]).await;
    let mut env = base_env(&db);
    env.extend([
        (
            "KAGE__WEBSHARE__API_KEY".to_owned(),
            WEBSHARE_TOKEN.to_owned(),
        ),
        ("KAGE__WEBSHARE__BASE_URL".to_owned(), mock.base_url()),
        ("KAGE__WEBSHARE__MAX_RETRIES".to_owned(), "0".to_owned()),
    ]);
    let table = ok(&env, &["proxy", "list", "--sync"]).await;
    assert!(
        table.contains("2 of a provider that is no longer configured"),
        "{table}"
    );
    let live = async || -> i64 { count(&db, "proxies", "state <> 'retired'").await };
    let refused = async |arguments: &[&str], why: &str| {
        let output = run(&env, arguments).await;
        let said = text(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{said}");
        assert!(said.contains(why), "{said}");
    };

    // Shown, and nothing changed.
    let shown = json(&env, &["proxy", "retire"]).await;
    assert_eq!(shown["provider"], "webshare");
    assert_eq!(shown["retired"], Value::Null);
    let former = shown["proxies"].as_array().unwrap();
    assert_eq!(former.len(), 2);
    assert_eq!(former[0]["why"], "former_provider");
    assert_eq!(former[0]["provider"], "static");
    let table = ok(&env, &["proxy", "retire"]).await;
    assert!(
        table.contains("2 proxies and 0 personas would end, for good; nothing was changed"),
        "{table}"
    );
    assert!(table.contains("kage proxy retire --confirm 2"), "{table}");
    assert!(!table.contains("hunter2"), "{table}");
    refused(
        &["proxy", "retire", "--confirm", "3"],
        "2 proxies would be retired, not 3",
    )
    .await;
    assert_eq!(live().await, 7);

    // A proxy the list names stays, and so does one nobody knows.
    let listed: String =
        sqlx::query_scalar("SELECT id::text FROM proxies WHERE provider = 'webshare' LIMIT 1")
            .fetch_one(db.store.pool())
            .await
            .unwrap();
    refused(
        &["proxy", "retire", &listed, "--confirm", "1"],
        "the list names",
    )
    .await;
    let nobody = "0199c2f0-0000-7000-8000-000000000001";
    refused(&["proxy", "retire", nobody], "there is no proxy").await;

    // One of them by its id, and it is gone for good.
    let first = former[0]["id"].as_str().unwrap();
    let table = ok(&env, &["proxy", "retire", first]).await;
    let command = format!("kage proxy retire {first} --confirm 1");
    assert!(table.contains(&command), "{table}");
    let gone = json(&env, &["proxy", "retire", first, "--confirm", "1"]).await;
    assert_eq!(gone["retired"], serde_json::json!([first]));
    refused(&["proxy", "retire", first], "is retired already").await;
    assert_eq!(live().await, 6);

    // A list that is empty looks like a mistake: its proxies are only
    // retired by name. One that cannot be read says nothing about them.
    let saved = mock.with(|state| std::mem::take(&mut state.proxies));
    let shown = json(&env, &["proxy", "retire"]).await;
    assert_eq!(shown["proxies"], serde_json::json!([]));
    let left_out = shown["left_out"].as_str().unwrap();
    assert!(left_out.contains("left out: 6 proxies"), "{left_out}");
    let named = json(&env, &["proxy", "retire", &listed]).await;
    assert_eq!(named["proxies"][0]["why"], "not_listed");
    let boom = serde_json::json!({ "detail": "boom" });
    mock.inject(None, "/api/v2/proxy/list/", 500, boom, 2);
    let shown = json(&env, &["proxy", "retire"]).await;
    assert_eq!(shown["proxies"], serde_json::json!([]));
    assert!(
        shown["left_out"]
            .as_str()
            .unwrap()
            .contains("cannot be read"),
        "{shown}"
    );
    refused(&["proxy", "retire", &listed], "cannot be read").await;

    // Cut from five to one: no sync believes it, the operator does.
    mock.with(|state| state.proxies = saved[..1].to_vec());
    let table = ok(&env, &["proxy", "list", "--sync"]).await;
    assert!(
        table.contains("`kage proxy retire` shows what it no longer names"),
        "{table}"
    );
    let table = ok(&env, &["proxy", "retire", "--confirm", "5"]).await;
    assert!(table.contains("5 proxies retired"), "{table}");
    let synced = json(&env, &["proxy", "list", "--sync"]).await;
    assert_eq!(synced["sync"]["suspect"], false);
    assert_eq!(synced["summary"]["former_provider"], 0);
    assert_eq!(live().await, 1);
    let table = ok(&env, &["proxy", "retire"]).await;
    assert!(table.contains("nothing to retire"), "{table}");
    let audited = "action = 'proxy.retire' AND actor = 'cli' AND outcome = 'success'";
    assert_eq!(count(&db, "audit_events", audited).await, 2);

    // Without a provider every proxy is a former one's; the host's own row
    // is nobody's to retire.
    let none = base_env(&db);
    let shown = json(&none, &["proxy", "retire"]).await;
    assert_eq!(shown["provider"], Value::Null);
    assert_eq!(shown["proxies"].as_array().unwrap().len(), 1);
    sqlx::query("UPDATE proxies SET provider = 'host' WHERE state <> 'retired'")
        .execute(db.store.pool())
        .await
        .unwrap();
    let host = shown["proxies"][0]["id"].as_str().unwrap();
    let shown = json(&none, &["proxy", "retire"]).await;
    assert_eq!(shown["proxies"], serde_json::json!([]));
    refused(&["proxy", "retire", host], "the host's own row").await;
}

/// F510: the last proxies of a former provider are retired while no server
/// runs. The next one has no provider and no proxy, and ends their personas
/// all the same; with their profiles deleted, nothing is left to run for.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_without_a_provider_ends_the_personas_of_retired_proxies() {
    let db = TestDb::migrated().await;
    let echo = Echo::start().await;
    let mut declared = base_env(&db);
    declared.push((
        "KAGE__PROXIES__STATIC_LIST".to_owned(),
        "198.51.100.10:8080:::DE\n".to_owned(),
    ));
    let personas = db.store.personas();
    assert!(!personas.any_to_end().await.unwrap());
    let listed = json(&declared, &["proxy", "list", "--sync"]).await;
    let proxy: ProxyId = listed["proxies"][0]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let lived = persona(proxy, Engine::Firefox);
    personas.insert(&lived).await.unwrap();
    let mut env = base_env(&db);
    env.extend(echo_env(&echo));
    let dir = tempfile::TempDir::new().unwrap();
    env.push((
        "KAGE__ARTIFACTS__DIR".to_owned(),
        dir.path().join("artifacts").to_str().unwrap().to_owned(),
    ));
    let retired = json(&env, &["proxy", "retire", "--confirm", "1"]).await;
    assert_eq!(retired["retired"].as_array().unwrap().len(), 1);
    assert_eq!(count(&db, "personas", "state = 'active'").await, 1);

    let mut server = Server::start(&env);
    let deadline = Instant::now() + Duration::from_secs(60);
    while count(&db, "personas", "state = 'retired'").await == 0 {
        server.must_run();
        assert!(
            Instant::now() < deadline,
            "the persona was not ended; the server said:\n{}",
            server.last_lines()
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    drop(server);

    // Its profile is still to be archived, and then to be deleted.
    assert!(personas.any_to_end().await.unwrap());
    let done = jiff::Timestamp::now();
    personas
        .modify(lived.id, |stored| {
            stored.profile_archived_at = Some(done);
            stored.profile_deleted_at = Some(done);
        })
        .await
        .unwrap();
    assert!(!personas.any_to_end().await.unwrap());
}

/// F343: a former provider's proxy whose address the list names too, and
/// which no sync carries over (here a plain exit that would become a
/// persona's), is left out until it is named by its id.
#[tokio::test(flavor = "multi_thread")]
async fn a_former_proxy_that_the_list_names_too_is_retired_by_its_id_only() {
    let db = TestDb::migrated().await;
    let mock = MockWebshare::start().await;
    let line = mock.with(|state| {
        state.add_proxies(1, "DE");
        let proxy = &state.proxies[0];
        format!(
            "{}:{}:{}:{}\n",
            proxy.ip, proxy.port, proxy.username, proxy.password
        )
    });
    let mut declared = base_env(&db);
    declared.push(("KAGE__PROXIES__STATIC_LIST".to_owned(), line));
    json(&declared, &["proxy", "list", "--sync"]).await;
    let mut env = base_env(&db);
    env.extend([
        (
            "KAGE__WEBSHARE__API_KEY".to_owned(),
            WEBSHARE_TOKEN.to_owned(),
        ),
        ("KAGE__WEBSHARE__BASE_URL".to_owned(), mock.base_url()),
    ]);
    json(&env, &["proxy", "list", "--sync"]).await;
    let former: String =
        sqlx::query_scalar("SELECT id::text FROM proxies WHERE provider = 'static'")
            .fetch_one(db.store.pool())
            .await
            .unwrap();

    let shown = json(&env, &["proxy", "retire"]).await;
    assert_eq!(shown["proxies"], serde_json::json!([]));
    let left_out = shown["left_out"].as_str().unwrap();
    assert!(
        left_out.contains("1 proxy of a former provider whose address the list names too"),
        "{left_out}"
    );
    let named = json(&env, &["proxy", "retire", &former]).await;
    assert_eq!(named["proxies"][0]["why"], "former_provider_and_listed");
    assert_eq!(named["left_out"], Value::Null);
    let gone = json(&env, &["proxy", "retire", &former, "--confirm", "1"]).await;
    assert_eq!(gone["retired"], serde_json::json!([former]));
    assert_eq!(count(&db, "proxies", "state <> 'retired'").await, 1);
}
