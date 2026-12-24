//! `kage cookies list|clear` (F8), as the real binary against a Postgres
//! container: the jars are listed without their values unless asked, a
//! clear deletes by proxy, by domain or both and leaves an audit event
//! that names no value, and a clear refuses while a server holds the
//! database's lock.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use chrono::{DateTime, SubsecRound, Utc};
use kage_core::domain::{
    ClaimedOs, CookieSameSite, Engine, HttpCookie, Persona, PersonaState, Proxy, ProxyProviderKind,
    ProxyScheme, ProxyState, Screen,
};
use kage_core::ids::{PersonaId, ProxyId};
use kage_core::secret::SealedSecret;
use kage_store::repo::HttpAsset;
use kage_store::{ServerLock, Store};
use serde_json::Value;
use sqlx::postgres::PgPoolOptions;
use tempfile::TempDir;
use testcontainers::ImageExt;
use testcontainers::runners::AsyncRunner;
use testcontainers_modules::postgres::Postgres;

const TOKEN: &str = "sidecar-token-77c1";
// 32 bytes as 64 hexadecimal characters.
const MASTER: &str = "0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e";
/// A value no output and no audit event may hold unless values were asked.
const VALUE: &str = "sess-7f3a-do-not-print";

fn shipped_policies() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../policies")
}

/// The binary with an empty environment.
fn kage(env: &[(&str, &str)]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_kage"));
    command.env_clear();
    if let Some(profile) = std::env::var_os("LLVM_PROFILE_FILE") {
        command.env("LLVM_PROFILE_FILE", profile);
    }
    command.envs(env.iter().copied());
    command
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn run(command: &mut Command) -> Output {
    command.output().expect("cannot run the kage binary")
}

#[track_caller]
fn ok(command: &mut Command) -> String {
    let output = run(command);
    assert!(
        output.status.success(),
        "{}\n{}",
        text(&output.stdout),
        text(&output.stderr)
    );
    assert!(
        !text(&output.stderr).contains(VALUE),
        "{}",
        text(&output.stderr)
    );
    text(&output.stdout)
}

fn json(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|error| panic!("not JSON ({error}): {text}"))
}

fn now() -> DateTime<Utc> {
    Utc::now().trunc_subsecs(6)
}

fn proxy(provider_ref: &str) -> Proxy {
    Proxy {
        id: ProxyId::new(),
        provider: ProxyProviderKind::Webshare,
        provider_ref: provider_ref.to_owned(),
        host: "198.51.100.10".to_owned(),
        port: 8080,
        username: SealedSecret::new(vec![0xfe, 0xed]),
        password: SealedSecret::new(vec![0xde, 0xad, 0xbe, 0xef]),
        scheme: ProxyScheme::Http,
        country: None,
        locale: None,
        timezone: None,
        city: None,
        asn: None,
        state: ProxyState::Healthy,
        consecutive_failures: 0,
        backoff_count: 0,
        backoff_until: None,
        failing_since: None,
        replacement: None,
        last_health: None,
        created_at: now(),
        retired_at: None,
    }
}

fn cookie(domain: &str, name: &str, value: &str) -> HttpCookie {
    HttpCookie {
        domain: domain.to_owned(),
        host_only: false,
        path: "/".to_owned(),
        name: name.to_owned(),
        value: value.to_owned(),
        secure: true,
        http_only: true,
        same_site: Some(CookieSameSite::Lax),
        expires_at: None,
        created_at: now(),
        last_used_at: now(),
    }
}

fn persona(proxy: ProxyId) -> Persona {
    let id = PersonaId::new();
    Persona {
        id,
        proxy_id: proxy,
        engine: Engine::Chromium,
        claimed_os: ClaimedOs::Linux,
        browser_major: 149,
        seed: kage_core::persona::seed_for(id),
        fingerprint: serde_json::json!({ "schema": 1 }),
        user_agent: "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like \
                     Gecko) Chrome/149.0.0.0 Safari/537.36"
            .to_owned(),
        hardware_concurrency: 8,
        wreq_profile: Some("chrome_149".to_owned()),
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
        profile_dir: kage_core::persona::profile_dir(Engine::Chromium, id),
        state: PersonaState::Active,
        cooling_reason: None,
        warmup_visits: 0,
        warmed_at: None,
        created_at: now(),
        retired_at: None,
        retire_reason: None,
        profile_archived_at: None,
        profile_archive: None,
        profile_deleted_at: None,
    }
}

fn remembered(host: &str) -> HttpAsset {
    HttpAsset {
        url: format!("https://{host}/a.js"),
        host: host.to_owned(),
        etag: Some("\"1\"".to_owned()),
        last_modified: None,
        fresh_until: None,
        policy: String::new(),
        varied_by: None,
        stored_at: now(),
    }
}

/// The audit events of an action, as `(target, details)`.
async fn audited(pool: &sqlx::PgPool, action: &str) -> Vec<(Option<String>, Value)> {
    sqlx::query_as("SELECT target, details FROM audit_events WHERE action = $1 ORDER BY at")
        .bind(action)
        .fetch_all(pool)
        .await
        .unwrap()
}

// One database followed through a listing, the clears and a running
// server: each step needs the one before.
#[tokio::test(flavor = "multi_thread")]
async fn the_jars_are_listed_without_values_and_cleared_only_with_no_server() {
    let container = Postgres::default()
        .with_tag("17.11-trixie")
        .start()
        .await
        .expect("cannot start the Postgres test container; is Docker running?");
    let port = container.get_host_port_ipv4(5432).await.unwrap();
    let host = container.get_host().await.unwrap();
    let database_url = format!("postgres://postgres:postgres@{host}:{port}/postgres");
    let dir = TempDir::new().unwrap();
    let artifacts = dir.path().join("artifacts");
    let policies = shipped_policies();
    let env = [
        ("KAGE__DATABASE__URL", database_url.as_str()),
        ("KAGE__SIDECAR__TOKEN", TOKEN),
        ("KAGE__SECRETS__MASTER_KEY", MASTER),
        ("KAGE__POLICIES__DIR", policies.to_str().unwrap()),
        ("KAGE__ARTIFACTS__DIR", artifacts.to_str().unwrap()),
        ("RUST_LOG", "info"),
    ];
    ok(kage(&env).arg("migrate"));
    let pool = PgPoolOptions::new().connect(&database_url).await.unwrap();
    let store = Store::from_pool(pool.clone());
    let first = proxy("ref-1");
    let second = proxy("ref-2");
    store.proxies().insert(&first).await.unwrap();
    store.proxies().insert(&second).await.unwrap();
    let jars = store.http_cookies();
    jars.replace(
        first.id,
        None,
        &[
            cookie("shop.example.org", "sid", VALUE),
            cookie("example.net", "consent", "yes"),
        ],
    )
    .await
    .unwrap();
    jars.replace(second.id, None, &[cookie("example.org", "sid", VALUE)])
        .await
        .unwrap();

    // What the persona behind the first proxy remembers of two sites.
    let visitor = persona(first.id);
    let owner = visitor.id;
    store.personas().insert(&visitor).await.unwrap();
    let assets = store.http_assets();
    let both = [remembered("cdn.example.org"), remembered("example.net")];
    assert!(assets.save(owner, first.id, &both, &[]).await.unwrap());

    // Nothing stored is "nothing", and nothing is written.
    let none = ok(kage(&env).args(["cookies", "list", "--domain", "nowhere.example"]));
    assert_eq!(none.trim(), "no cookies stored");

    // A listing never holds a value, as a table or as JSON, and writes no
    // event.
    let table = ok(kage(&env).args(["cookies", "list"]));
    assert!(table.starts_with("PROXY "), "{table}");
    assert!(!table.contains(VALUE), "{table}");
    assert!(table.contains("(22 bytes, --show-values)"), "{table}");
    assert!(table.contains("secure,httponly"), "{table}");
    let listed = json(&ok(kage(&env).args(["cookies", "list", "--json"])));
    let cookies = listed["cookies"].as_array().unwrap();
    assert_eq!(cookies.len(), 3);
    assert!(cookies.iter().all(|cookie| cookie.get("value").is_none()));
    assert!(!listed.to_string().contains(VALUE));
    let one = json(&ok(kage(&env).args([
        "cookies",
        "list",
        "--json",
        "--proxy",
        &first.id.to_string(),
        "--domain",
        "Example.ORG",
    ])));
    assert_eq!(one["cookies"].as_array().unwrap().len(), 1);
    assert_eq!(one["cookies"][0]["name"], "sid");
    assert_eq!(one["cookies"][0]["domain"], "shop.example.org");
    assert_eq!(one["cookies"][0]["value_bytes"], 22);
    assert_eq!(audited(&pool, "cookies.show_values").await.len(), 0);

    // Values only when asked, with an event that names no value.
    let shown = json(&ok(kage(&env).args([
        "cookies",
        "list",
        "--json",
        "--show-values",
        "--domain",
        "example.org",
    ])));
    let values: Vec<&str> = shown["cookies"]
        .as_array()
        .unwrap()
        .iter()
        .map(|cookie| cookie["value"].as_str().unwrap())
        .collect();
    assert_eq!(values, [VALUE, VALUE]);
    let events = audited(&pool, "cookies.show_values").await;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].1["cookies"], 2);
    assert_eq!(events[0].1["domain"], "example.org");
    assert!(!events[0].1.to_string().contains(VALUE));

    // An unknown proxy is said so, not taken for an empty jar.
    let nobody = ProxyId::new().to_string();
    let unknown = run(kage(&env).args(["cookies", "list", "--proxy", &nobody]));
    assert!(!unknown.status.success());
    assert!(
        text(&unknown.stderr).contains(&format!("no proxy {nobody}")),
        "{}",
        text(&unknown.stderr)
    );

    // While a server holds the database's lock, a clear changes nothing.
    let server = ServerLock::take(&store).await.unwrap().unwrap();
    let refused = run(kage(&env).args(["cookies", "clear", "--domain", "example.org"]));
    assert!(!refused.status.success());
    assert!(
        text(&refused.stderr).contains("a kage server is running on this database"),
        "{}",
        text(&refused.stderr)
    );
    assert_eq!(jars.list_jars(None, None, false).await.unwrap().len(), 3);
    assert_eq!(assets.count(owner).await.unwrap(), 2);
    assert_eq!(audited(&pool, "cookies.clear").await.len(), 0);
    // A listing still works next to it.
    ok(kage(&env).args(["cookies", "list"]));
    server.release().await.unwrap();

    // A domain in one jar; then a domain in every jar; then a whole jar.
    let cleared = ok(kage(&env).args([
        "cookies",
        "clear",
        "--proxy",
        &second.id.to_string(),
        "--domain",
        "shop.example.org",
    ]));
    assert!(cleared.starts_with("deleted 0 cookies"), "{cleared}");
    let cleared = json(&ok(kage(&env).args([
        "cookies",
        "clear",
        "--domain",
        ".example.org",
        "--json",
    ])));
    assert_eq!(cleared["deleted"], 2);
    assert_eq!(cleared["domain"], "example.org");
    // A validator names the visitor as a cookie does: it goes with them.
    assert_eq!(cleared["assets_deleted"], 1);
    assert_eq!(assets.count(owner).await.unwrap(), 1);
    let left = jars.list_jars(None, None, false).await.unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].name, "consent");
    let cleared = ok(kage(&env).args(["cookies", "clear", "--proxy", &first.id.to_string()]));
    assert_eq!(
        cleared.trim(),
        format!(
            "deleted 1 cookie in the jar of proxy {}\nforgot 1 remembered asset of the same scope",
            first.id
        )
    );
    assert_eq!(assets.count(owner).await.unwrap(), 0);
    assert_eq!(jars.list_jars(None, None, false).await.unwrap(), []);
    let events = audited(&pool, "cookies.clear").await;
    assert_eq!(events.len(), 3);
    assert_eq!(events[1].0, None);
    assert_eq!(events[1].1["deleted"], 2);
    assert_eq!(events[1].1["assets_deleted"], 1);
    assert_eq!(events[2].0, Some(first.id.to_string()));
    assert_eq!(events[2].1["deleted"], 1);
    // The site at an IPv6 address, written as an address bar shows it: its
    // cookies and what is remembered of its assets (F378).
    jars.replace(first.id, None, &[cookie("2001:db8::7", "sid", VALUE)])
        .await
        .unwrap();
    let there = [remembered("[2001:db8::7]")];
    assert!(assets.save(owner, first.id, &there, &[]).await.unwrap());
    let address = ["--domain", "[2001:db8::7]", "--json"];
    let listed = json(&ok(kage(&env).args(["cookies", "list"]).args(address)));
    assert_eq!(listed["cookies"].as_array().unwrap().len(), 1);
    let cleared = json(&ok(kage(&env).args(["cookies", "clear"]).args(address)));
    assert_eq!(cleared["deleted"], 1);
    assert_eq!(cleared["assets_deleted"], 1);
    // A clear whose audit event cannot be written is done, shown, and
    // fails (spec §19, F135).
    jars.replace(first.id, None, &[cookie("example.org", "a", "b")])
        .await
        .unwrap();
    for statement in [
        "CREATE FUNCTION refuse_audit() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN RAISE EXCEPTION 'audit refused for the test'; END $$",
        "CREATE TRIGGER refuse_audit BEFORE INSERT ON audit_events \
         FOR EACH ROW EXECUTE FUNCTION refuse_audit()",
    ] {
        sqlx::query(statement).execute(&pool).await.unwrap();
    }
    let unaudited = run(kage(&env).args(["cookies", "clear", "--domain", "example.org"]));
    assert_eq!(
        unaudited.status.code(),
        Some(1),
        "{}",
        text(&unaudited.stderr)
    );
    assert!(text(&unaudited.stdout).starts_with("deleted 1 cookie "));
    assert!(
        text(&unaudited.stderr).contains("audit event could not be written"),
        "{}",
        text(&unaudited.stderr)
    );
    assert_eq!(jars.list_jars(None, None, false).await.unwrap(), []);
    pool.close().await;
}
