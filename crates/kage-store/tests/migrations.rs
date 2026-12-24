//! The migrations: they apply from an empty database, applying them again
//! changes nothing, the schema they build is the one spec §18 lists, and a
//! migration builds an index on a table in use without holding its writes.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::collections::BTreeSet;
use std::path::Path;

use chrono::Duration;
use common::{TestDb, now};
use kage_core::config::Config;
use kage_store::repo::RobotsCacheEntry;
use kage_store::{Store, StoreError};

/// Every table spec §18 names. Milestone M6 added columns, no table; M7
/// added `bandwidth_usage`, M9 the two tables of the webhook deliveries,
/// M15 `site_exits`, 2.2.0 `http_cookie_changes`, F74 `plain_exit_sites`,
/// F26 `http_assets`.
const SPEC_TABLES: [&str; 27] = [
    "api_keys",
    "artifacts",
    "attempts",
    "audit_events",
    "bandwidth_usage",
    "crawl_frontier",
    "domain_breakers",
    "health_events",
    "http_assets",
    "http_cookie_changes",
    "http_cookies",
    "job_items",
    "jobs",
    "persona_domain_state",
    "personas",
    "plain_exit_sites",
    "proxies",
    "requests",
    "response_cache",
    "results",
    "robots_cache",
    "selftest_runs",
    "sessions",
    "site_exits",
    "site_scouts",
    "webhook_attempts",
    "webhook_deliveries",
];

async fn tables(store: &Store) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT table_name::text FROM information_schema.tables
         WHERE table_schema = 'public' AND table_name <> '_sqlx_migrations'
         ORDER BY table_name",
    )
    .fetch_all(store.pool())
    .await
    .unwrap()
}

async fn applied_count(store: &Store) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM _sqlx_migrations WHERE success")
        .fetch_one(store.pool())
        .await
        .unwrap()
}

#[tokio::test]
async fn migrations_apply_from_an_empty_database() {
    let db = TestDb::empty().await;

    // Before: nothing applied, nothing created, and the status says so.
    assert_eq!(tables(&db.store).await, Vec::<String>::new());
    let before = db.store.migration_status().await.unwrap();
    assert!(!before.is_clean());
    assert_eq!(before.pending().len(), before.migrations.len());
    assert!(before.migrations.iter().all(|migration| !migration.applied));
    assert!(before.migrations.len() >= 7);

    db.store.migrate().await.unwrap();

    // After: exactly the tables of spec §18.
    assert_eq!(tables(&db.store).await, SPEC_TABLES);
    let after = db.store.migration_status().await.unwrap();
    assert!(after.is_clean(), "{after:?}");
    assert_eq!(after.pending(), Vec::<i64>::new());
    assert_eq!(after.modified(), Vec::<i64>::new());
    assert_eq!(after.unknown_versions, Vec::<i64>::new());
    assert!(
        after
            .migrations
            .iter()
            .all(|migration| migration.applied && migration.checksum_matches == Some(true))
    );
    // Versions are consecutive from 1, so none was skipped or renumbered.
    let versions: Vec<i64> = after
        .migrations
        .iter()
        .map(|migration| migration.version)
        .collect();
    let expected: Vec<i64> = (1..=i64::try_from(versions.len()).unwrap()).collect();
    assert_eq!(versions, expected);
    assert!(
        after
            .migrations
            .iter()
            .all(|migration| !migration.description.is_empty())
    );
}

#[tokio::test]
async fn applying_the_migrations_again_changes_nothing() {
    let db = TestDb::migrated().await;
    let applied = applied_count(&db.store).await;
    let tables_before = tables(&db.store).await;
    // A row proves the second run did not rebuild anything.
    let proxy = common::proxy("ref-1");
    db.store.proxies().insert(&proxy).await.unwrap();

    db.store.migrate().await.unwrap();
    db.store.migrate().await.unwrap();

    assert_eq!(applied_count(&db.store).await, applied);
    assert_eq!(tables(&db.store).await, tables_before);
    assert_eq!(db.store.proxies().get(proxy.id).await.unwrap(), Some(proxy));
    assert!(db.store.migration_status().await.unwrap().is_clean());
}

#[tokio::test]
async fn status_reports_a_database_that_is_ahead_or_was_modified() {
    let db = TestDb::migrated().await;

    // A version this binary does not carry: the database is ahead.
    sqlx::query(
        "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time)
         VALUES (9999, 'from the future', true, '\\x00', 0)",
    )
    .execute(db.store.pool())
    .await
    .unwrap();
    let ahead = db.store.migration_status().await.unwrap();
    assert_eq!(ahead.unknown_versions, [9999]);
    assert!(!ahead.is_clean());
    sqlx::query("DELETE FROM _sqlx_migrations WHERE version = 9999")
        .execute(db.store.pool())
        .await
        .unwrap();

    // An applied migration whose file changed afterwards.
    sqlx::query("UPDATE _sqlx_migrations SET checksum = '\\x00' WHERE version = 1")
        .execute(db.store.pool())
        .await
        .unwrap();
    let modified = db.store.migration_status().await.unwrap();
    assert_eq!(modified.modified(), [1]);
    assert!(!modified.is_clean());
    // Running the migrations refuses to continue on top of it.
    assert!(matches!(
        db.store.migrate().await,
        Err(StoreError::Migrate(_))
    ));
}

async fn rejects(store: &Store, sql: &'static str) -> bool {
    sqlx::query(sql).execute(store.pool()).await.is_err()
}

#[tokio::test]
async fn the_schema_rejects_values_outside_the_domain_model() {
    let db = TestDb::migrated().await;
    let store = &db.store;
    let persona = common::seed_persona(store).await;
    let key = common::seed_key(store).await;

    // Enum columns only take the names of the domain model.
    assert!(
        rejects(
            store,
            "INSERT INTO proxies (id, provider, provider_ref, host, port, username, password, state, created_at)
             VALUES (gen_random_uuid(), 'webshare', 'x', 'h', 8080, 'u', '\\x00', 'zombie', now())",
        )
        .await
    );
    assert!(
        rejects(
            store,
            "INSERT INTO proxies (id, provider, provider_ref, host, port, username, password, created_at)
             VALUES (gen_random_uuid(), 'webshare', 'y', 'h', 0, 'u', '\\x00', now())",
        )
        .await
    );
    assert!(
        rejects(
            store,
            "INSERT INTO proxies (id, provider, provider_ref, host, port, username, password, country, created_at)
             VALUES (gen_random_uuid(), 'webshare', 'z', 'h', 8080, 'u', '\\x00', 'Germany', now())",
        )
        .await
    );
    assert!(rejects(store, "UPDATE personas SET engine = 'netscape'").await);
    assert!(rejects(store, "UPDATE personas SET state = 'asleep'").await);
    assert!(rejects(store, "UPDATE api_keys SET scopes = ARRAY['fetch', 'root']").await);
    assert!(rejects(store, "UPDATE api_keys SET secret_hash = '\\x0102'").await);
    assert!(rejects(store, "UPDATE api_keys SET requests_per_minute = 0").await);

    // One persona per proxy.
    let second = sqlx::query(
        "INSERT INTO personas (id, proxy_id, engine, claimed_os, browser_major, fingerprint, locale,
                               languages, timezone, screen, profile_dir, created_at)
         SELECT gen_random_uuid(), proxy_id, engine, claimed_os, browser_major, fingerprint, locale,
                languages, timezone, screen, profile_dir, created_at
         FROM personas WHERE id = $1",
    )
    .bind(persona.id.as_uuid())
    .execute(store.pool())
    .await;
    assert!(second.is_err());

    // A session id follows the same rule as the domain type.
    let bad_session = sqlx::query(
        "INSERT INTO sessions (api_key_id, id, persona_id, created_at, last_used_at, expires_at)
         VALUES ($1, 'has space', $2, now(), now(), now())",
    )
    .bind(key.id.as_uuid())
    .bind(persona.id.as_uuid())
    .execute(store.pool())
    .await;
    assert!(bad_session.is_err());

    // Artifacts are addressed by a real SHA-256.
    assert!(
        rejects(
            store,
            "INSERT INTO artifacts (id, content_hash, kind, content_type, size_bytes, stored_bytes, encoding, created_at, expires_at)
             VALUES (gen_random_uuid(), 'nothex', 'raw_body', 'text/html', 1, 1, 'identity', now(), now())",
        )
        .await
    );
    // An audit event names a key only when its actor is a key.
    let stray_key = sqlx::query(
        "INSERT INTO audit_events (id, at, actor, api_key_id, action, outcome, details)
         VALUES (gen_random_uuid(), now(), 'cli', $1, 'x', 'success', '{}')",
    )
    .bind(key.id.as_uuid())
    .execute(store.pool())
    .await;
    assert!(stray_key.is_err());
}

#[tokio::test]
async fn the_store_connects_from_configuration() {
    let db = TestDb::migrated().await;
    let env = |url: &str| {
        vec![
            ("KAGE__DATABASE__URL".to_owned(), url.to_owned()),
            ("KAGE__DATABASE__MAX_CONNECTIONS".to_owned(), "2".to_owned()),
            (
                "KAGE__DATABASE__CONNECT_TIMEOUT".to_owned(),
                "2s".to_owned(),
            ),
            ("KAGE__SIDECAR__TOKEN".to_owned(), "token".to_owned()),
            ("KAGE__SECRETS__MASTER_KEY".to_owned(), "0f".repeat(32)),
        ]
    };

    let config = Config::load(None, env(&db.url)).unwrap();
    let store = Store::connect(&config.database).await.unwrap();
    assert!(store.migration_status().await.unwrap().is_clean());
    assert_eq!(store.pool().options().get_max_connections(), 2);
    store.close().await;
    assert!(store.migration_status().await.is_err());

    // Nothing listens here: the connection fails instead of hanging.
    let unreachable = Config::load(None, env("postgres://kage:pw@127.0.0.1:1/kage")).unwrap();
    let error = Store::connect(&unreachable.database).await.unwrap_err();
    assert!(matches!(error, StoreError::Database(_)));
    // The error never repeats the password from the URL.
    assert!(!error.to_string().contains(":pw@"));
}

/// The version of the migration that clears the empty `robots.txt` rows
/// 2.0.1 kept (F99).
const EMPTY_ROBOTS_FILES: i64 = 19;

/// A `robots_cache` row of `origin` as a scout's answer kept it.
fn robots_row(
    origin: &str,
    status: Option<u16>,
    body: Option<&str>,
    unreachable: bool,
) -> RobotsCacheEntry {
    let fetched_at = now() - Duration::hours(2);
    RobotsCacheEntry {
        origin: origin.to_owned(),
        site: "example.org".to_owned(),
        fetched_at,
        expires_at: fetched_at + Duration::hours(24),
        status,
        body: body.map(str::to_owned),
        unreachable,
    }
}

async fn robots_origins(store: &Store) -> Vec<String> {
    sqlx::query_scalar("SELECT origin FROM robots_cache ORDER BY origin")
        .fetch_all(store.pool())
        .await
        .unwrap()
}

/// Makes the database look as 2.0.1 left it: every migration but the one
/// of 2.0.2 applied, so the next `migrate` is the upgrade.
async fn forget_the_empty_files_migration(store: &Store) {
    sqlx::query("DELETE FROM _sqlx_migrations WHERE version = $1")
        .bind(EMPTY_ROBOTS_FILES)
        .execute(store.pool())
        .await
        .unwrap();
    let status = store.migration_status().await.unwrap();
    assert_eq!(status.pending(), [EMPTY_ROBOTS_FILES]);
}

/// F99: until 2.0.2 a `robots.txt` the plain client of level 0 asked for
/// first was kept as a file with nothing in it (a `2xx`, an empty body),
/// so `enforce` enforced nothing for a day. The upgrade's migration
/// deletes exactly those rows, so the scout asks again, and keeps every
/// honest one: a real file, "no file" (a `404`), "could not be had".
#[tokio::test]
async fn the_upgrade_clears_the_empty_robots_files_2_0_1_kept_and_nothing_else() {
    let db = TestDb::migrated().await;
    let store = &db.store;
    forget_the_empty_files_migration(store).await;

    let rows = [
        // What the bug wrote: a fetched file with nothing in it.
        robots_row("https://empty.example.org", Some(200), Some(""), false),
        robots_row("https://empty-due.example.org", Some(204), Some(""), false),
        // A real file, however short.
        robots_row(
            "https://file.example.org",
            Some(200),
            Some("User-agent: *\nDisallow: /private\n"),
            false,
        ),
        robots_row("https://newline.example.org", Some(200), Some("\n"), false),
        // No file: everything is allowed.
        robots_row("https://missing.example.org", Some(404), None, false),
        // It could not be had: a server error, a timeout.
        robots_row("https://down.example.org", Some(503), None, true),
        robots_row("https://silent.example.org", None, None, true),
    ];
    for row in &rows {
        store.robots_cache().put(row).await.unwrap();
    }

    store.migrate().await.unwrap();

    assert!(store.migration_status().await.unwrap().is_clean());
    assert_eq!(
        robots_origins(store).await,
        [
            "https://down.example.org",
            "https://file.example.org",
            "https://missing.example.org",
            "https://newline.example.org",
            "https://silent.example.org",
        ]
    );
    // What is kept is kept as it was.
    for row in rows.iter().skip(2) {
        assert_eq!(
            store
                .robots_cache()
                .get(&row.origin)
                .await
                .unwrap()
                .as_ref(),
            Some(row)
        );
    }

    // Once: an empty file kept after the upgrade (2.0.2 keeps what the
    // site sent, and a site may send nothing) stays when the migrations
    // run again.
    let honest = robots_row("https://empty.example.org", Some(200), Some(""), false);
    store.robots_cache().put(&honest).await.unwrap();
    store.migrate().await.unwrap();
    assert_eq!(
        store.robots_cache().get(&honest.origin).await.unwrap(),
        Some(honest)
    );

    // Idempotent: run once more as if it had not been, it deletes what has
    // the bug's shape and nothing else.
    forget_the_empty_files_migration(store).await;
    store.migrate().await.unwrap();
    assert_eq!(robots_origins(store).await.len(), 5);
    assert!(store.migration_status().await.unwrap().is_clean());
}

/// F74: the sites that have a plain exit when the upgrade comes have seen
/// its address as one, and that is remembered from then on.
#[tokio::test]
async fn the_upgrade_remembers_the_plain_exits_the_sites_have() {
    let db = TestDb::migrated().await;
    let store = &db.store;
    for back in [
        "DROP TABLE plain_exit_sites",
        "DELETE FROM _sqlx_migrations WHERE version = 26",
    ] {
        sqlx::query(back).execute(store.pool()).await.unwrap();
    }
    let mut proxy = common::proxy("ref-1");
    proxy.country = None;
    proxy.last_health = serde_json::from_value(serde_json::json!({
        "checked_at": now(), "reachable": true, "exit_ip": "203.0.113.7",
    }))
    .unwrap();
    store.proxies().insert(&proxy).await.unwrap();
    sqlx::query("INSERT INTO site_exits (site, proxy_id, chosen_at) VALUES ($1, $2, $3)")
        .bind("shop.example")
        .bind(proxy.id.as_uuid())
        .bind(now())
        .execute(store.pool())
        .await
        .unwrap();

    store.migrate().await.unwrap();

    let persona = common::persona(proxy.id);
    store.personas().insert(&persona).await.unwrap();
    let sites = ["other.example", "shop.example"].map(str::to_owned);
    assert_eq!(
        store.site_exits().former(&sites).await.unwrap(),
        [("shop.example".to_owned(), persona.id)]
    );
    let address: String =
        sqlx::query_scalar("SELECT exit_ip FROM plain_exit_sites WHERE site = 'shop.example'")
            .fetch_one(store.pool())
            .await
            .unwrap();
    assert_eq!(address, "203.0.113.7");
    let exit = store.site_exits().get("shop.example").await.unwrap();
    assert_eq!(exit, Some(proxy.id));
}

/// F434: 0031 needs `jobs` to itself for a moment. While another session holds
/// the table it lets everybody else through, and it is applied once that one is
/// done.
#[tokio::test]
async fn the_column_on_jobs_holds_nobody_up_while_it_waits() {
    let db = TestDb::migrated().await;
    let store = &db.store;
    let key = common::seed_key(store).await;
    for back in [
        "ALTER TABLE jobs DROP COLUMN lost_leases",
        "DELETE FROM _sqlx_migrations WHERE version = 31",
    ] {
        sqlx::query(back).execute(store.pool()).await.unwrap();
    }
    sqlx::query(
        "INSERT INTO jobs (id, api_key_id, kind, state, spec, items_total, created_at)
         VALUES (gen_random_uuid(), $1, 'batch', 'queued', '{}', 1, now())",
    )
    .bind(key.id.as_uuid())
    .execute(store.pool())
    .await
    .unwrap();

    // A long read, as a backup's.
    let mut reader = store.pool().begin().await.unwrap();
    sqlx::query("SELECT id FROM jobs")
        .execute(&mut *reader)
        .await
        .unwrap();
    let migrating = tokio::spawn({
        let store = store.clone();
        async move { store.migrate().await }
    });
    // Each time it is seen to wait, a write of the server's comes after it.
    for _ in 0..2 {
        let mut waits = false;
        for _ in 0..1000 {
            waits = sqlx::query_scalar(
                "SELECT count(*) > 0 FROM pg_locks
                 WHERE NOT granted AND relation = 'jobs'::regclass",
            )
            .fetch_one(store.pool())
            .await
            .unwrap();
            if waits {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(waits, "the migration does not wait for the reader");
        let mut writer = store.pool().begin().await.unwrap();
        sqlx::raw_sql("SET LOCAL lock_timeout = '30s'; UPDATE jobs SET state = 'running'")
            .execute(&mut *writer)
            .await
            .unwrap();
        writer.commit().await.unwrap();
    }
    assert!(!migrating.is_finished());
    reader.rollback().await.unwrap();

    migrating.await.unwrap().unwrap();
    assert!(store.migration_status().await.unwrap().is_clean());
    let lost: Vec<i32> = sqlx::query_scalar("SELECT lost_leases FROM jobs")
        .fetch_all(store.pool())
        .await
        .unwrap();
    assert_eq!(lost, [0]);
}

/// F447: 0032 lets everybody through while it waits for `http_cookie_changes`,
/// and a change of before kept its place.
#[tokio::test]
async fn the_column_on_cookie_changes_holds_nobody_up_while_it_waits() {
    let db = TestDb::migrated().await;
    let store = &db.store;
    let proxy = common::proxy("ref-1");
    store.proxies().insert(&proxy).await.unwrap();
    let persona = common::persona(proxy.id);
    store.personas().insert(&persona).await.unwrap();
    for back in [
        "ALTER TABLE http_cookie_changes DROP COLUMN moved",
        "DELETE FROM _sqlx_migrations WHERE version = 32",
    ] {
        sqlx::query(back).execute(store.pool()).await.unwrap();
    }

    let mut reader = store.pool().begin().await.unwrap();
    sqlx::query("SELECT name FROM http_cookie_changes")
        .execute(&mut *reader)
        .await
        .unwrap();
    let migrating = tokio::spawn({
        let store = store.clone();
        async move { store.migrate().await }
    });
    let mut waits = false;
    for _ in 0..1000 {
        waits = sqlx::query_scalar(
            "SELECT count(*) > 0 FROM pg_locks
             WHERE NOT granted AND relation = 'http_cookie_changes'::regclass",
        )
        .fetch_one(store.pool())
        .await
        .unwrap();
        if waits {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(waits, "the migration does not wait for the reader");
    let mut writer = store.pool().begin().await.unwrap();
    sqlx::query("SET LOCAL lock_timeout = '30s'")
        .execute(&mut *writer)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO http_cookie_changes
             (proxy_id, persona_id, domain, host_only, path, name, secure, offered)
         VALUES ($1, $2, 'shop.example', false, '/', 'sid', true, false)",
    )
    .bind(proxy.id.as_uuid())
    .bind(persona.id.as_uuid())
    .execute(&mut *writer)
    .await
    .unwrap();
    writer.commit().await.unwrap();
    assert!(!migrating.is_finished());
    reader.rollback().await.unwrap();

    migrating.await.unwrap().unwrap();
    assert!(store.migration_status().await.unwrap().is_clean());
    let moved: Vec<bool> = sqlx::query_scalar("SELECT moved FROM http_cookie_changes")
        .fetch_all(store.pool())
        .await
        .unwrap();
    assert_eq!(moved, [false]);
}

/// The migrations that build an index on a table they did not create
/// without `CONCURRENTLY`, which holds every write to the table while the
/// index is built, and every read too for a constraint's index (0014 and
/// 0017; F269). They are kept as they shipped: changing one would change
/// its checksum, which a migrated database refuses. Every migration after
/// them builds such an index concurrently.
const BUILT_WHILE_WRITES_WAIT: [&str; 7] = [
    "0008_proxy_pool_state.sql",
    "0010_personas.sql",
    "0012_api.sql",
    "0013_jobs_and_webhooks.sql",
    "0014_crawl.sql",
    "0017_levels_and_egress.sql",
    "0021_jobs_open_carried_idx.sql",
];

/// The last migration the recorded exceptions may come from.
const LAST_RECORDED: usize = 22;

/// How an index is built.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Build {
    /// `CREATE INDEX`: writes to the table wait; reads go on.
    Plain,
    /// `CREATE INDEX CONCURRENTLY` or `REINDEX ... CONCURRENTLY`: nothing
    /// waits, outside a transaction only.
    Concurrently,
    /// `REINDEX` without `CONCURRENTLY`: writes wait, and so does every
    /// read that would use the index.
    Reindex,
    /// A `UNIQUE`, `PRIMARY KEY` or `EXCLUDE` constraint added to a table
    /// (`ALTER TABLE`) without `USING INDEX`: its index is built under a
    /// lock that stops reads too.
    Constraint,
}

/// What a migration says of its indexes, read from its SQL.
#[derive(Debug, Default)]
struct IndexBuilds {
    /// Tables the migration creates (not `IF NOT EXISTS`: that one may be
    /// in use already).
    created: BTreeSet<String>,
    /// Tables it builds an index on, and how.
    indexed: Vec<(String, Build)>,
    /// Statements, comments and empty ones left out.
    statements: usize,
    /// Whether sqlx runs it outside a transaction.
    no_transaction: bool,
}

/// The SQL without its comments. Strings and dollar-quoted bodies are not
/// told apart: Kage's migrations hold no `--` or `/*` inside one.
fn without_comments(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len());
    let mut rest = sql;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("--") {
            rest = after.find('\n').map_or("", |end| &after[end..]);
        } else if let Some(after) = rest.strip_prefix("/*") {
            rest = after.find("*/").map_or("", |end| &after[end + 2..]);
            out.push(' ');
        } else {
            let next = rest.chars().next().unwrap();
            out.push(next);
            rest = &rest[next.len_utf8()..];
        }
    }
    out
}

/// A table's name as a statement names it: without its schema and quotes
/// (Kage's tables are all in `public`, unquoted).
fn table_name(token: &str) -> String {
    token
        .rsplit('.')
        .next()
        .unwrap_or(token)
        .trim_matches('"')
        .to_ascii_lowercase()
}

/// The words of one statement, upper case.
fn words(statement: &str) -> Vec<String> {
    statement
        .split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | ','))
        .filter(|word| !word.is_empty())
        .map(str::to_ascii_uppercase)
        .collect()
}

/// What one statement creates or builds, into `builds`.
fn read_statement(words: &[String], builds: &mut IndexBuilds) {
    let at = |index: usize| words.get(index).map_or("", String::as_str);
    let has = |word: &str| words.iter().any(|each| each == word);
    match at(0) {
        "CREATE" => {
            let mut next = 1;
            while matches!(at(next), "UNLOGGED" | "TEMP" | "TEMPORARY") {
                next += 1;
            }
            if at(next) == "TABLE" {
                if at(next + 1) != "IF" {
                    builds.created.insert(table_name(at(next + 1)));
                }
                return;
            }
            if at(next) == "UNIQUE" {
                next += 1;
            }
            if at(next) != "INDEX" {
                return;
            }
            let Some(on) = words.iter().position(|word| word == "ON") else {
                return;
            };
            let table = if at(on + 1) == "ONLY" { on + 2 } else { on + 1 };
            let build = if has("CONCURRENTLY") {
                Build::Concurrently
            } else {
                Build::Plain
            };
            builds.indexed.push((table_name(at(table)), build));
        }
        "REINDEX" => {
            let build = if has("CONCURRENTLY") {
                Build::Concurrently
            } else {
                Build::Reindex
            };
            let name = words
                .iter()
                .skip(1)
                .find(|word| !matches!(word.as_str(), "TABLE" | "INDEX" | "CONCURRENTLY"))
                .map_or("", String::as_str);
            builds.indexed.push((table_name(name), build));
        }
        "ALTER" if at(1) == "TABLE" => {
            let mut next = 2;
            if at(next) == "IF" {
                next += 2;
            }
            if at(next) == "ONLY" {
                next += 1;
            }
            // One statement may add several: each needs an index of its
            // own to use. `USING INDEX TABLESPACE` only says where a new
            // one goes.
            let constraints = words
                .iter()
                .filter(|word| matches!(word.as_str(), "UNIQUE" | "PRIMARY" | "EXCLUDE"))
                .count();
            let ready = (0..words.len())
                .filter(|index| {
                    at(*index) == "USING"
                        && at(index + 1) == "INDEX"
                        && at(index + 2) != "TABLESPACE"
                })
                .count();
            if constraints > ready {
                builds
                    .indexed
                    .push((table_name(at(next)), Build::Constraint));
            }
        }
        _ => {}
    }
}

fn index_builds(sql: &str) -> IndexBuilds {
    let code = without_comments(sql);
    let mut builds = IndexBuilds {
        no_transaction: sql.starts_with("-- no-transaction"),
        ..IndexBuilds::default()
    };
    for statement in code.split(';') {
        let words = words(statement);
        if words.is_empty() {
            continue;
        }
        builds.statements += 1;
        read_statement(&words, &mut builds);
    }
    builds
}

/// What is wrong with a migration's index builds, if anything: an index
/// on a table in use built without `CONCURRENTLY` (a plain build, a
/// `REINDEX`, a constraint's), or one built concurrently in a migration
/// that sqlx runs in a transaction or that holds more than that statement
/// (Postgres runs several statements of one query in a transaction, where
/// `CONCURRENTLY` fails).
fn index_problems(sql: &str) -> Vec<String> {
    let builds = index_builds(sql);
    let mut problems = Vec::new();
    for (table, build) in &builds.indexed {
        let in_use = !builds.created.contains(table);
        match build {
            Build::Plain if in_use => problems.push(format!(
                "an index on `{table}`, a table in use, is built without CONCURRENTLY: \
                 its writes wait"
            )),
            Build::Reindex if in_use => problems.push(format!(
                "`{table}` is reindexed without CONCURRENTLY: its writes wait, and the \
                 reads that use the index"
            )),
            Build::Constraint if in_use => problems.push(format!(
                "a constraint of `{table}`, a table in use, builds its index under a lock \
                 that stops reads too: build the index CONCURRENTLY first, then add the \
                 constraint USING INDEX"
            )),
            Build::Concurrently if !builds.no_transaction => problems.push(format!(
                "an index on `{table}` is built CONCURRENTLY in a transaction: the file \
                 must begin with `-- no-transaction`"
            )),
            Build::Concurrently if builds.statements > 1 => problems.push(format!(
                "an index on `{table}` is built CONCURRENTLY next to other statements: \
                 give it a migration of its own"
            )),
            _ => {}
        }
    }
    problems
}

#[test]
fn the_index_check_tells_a_build_that_holds_writes() {
    let fine = [
        "CREATE TABLE things (id uuid PRIMARY KEY);\n\
         CREATE INDEX things_idx ON things (id);\n\
         ALTER TABLE things ADD CONSTRAINT things_id_key UNIQUE (id);",
        "CREATE UNLOGGED TABLE public.\"Things\" (id uuid);\n\
         CREATE UNIQUE INDEX things_idx ON public.\"Things\" (id);",
        "-- no-transaction\n-- Why it is here.\n\
         CREATE INDEX CONCURRENTLY IF NOT EXISTS jobs_x_idx ON jobs (api_key_id)\n\
         WHERE state IN ('queued', 'running');\n",
        "-- no-transaction\nREINDEX INDEX CONCURRENTLY jobs_x_idx;",
        "ALTER TABLE jobs ADD COLUMN x int; -- CREATE INDEX a ON jobs (x);",
        "ALTER TABLE jobs ADD CONSTRAINT jobs_x_key UNIQUE USING INDEX jobs_x_idx;",
        "ALTER TABLE jobs ADD CONSTRAINT jobs_x_check CHECK (x > 0);",
    ];
    for sql in fine {
        assert_eq!(index_problems(sql), Vec::<String>::new(), "{sql}");
    }
    let holding = [
        "CREATE INDEX jobs_x_idx ON jobs (api_key_id);",
        "create unique index jobs_x_idx on only jobs(api_key_id);",
        "CREATE INDEX ON jobs (api_key_id);",
        "CREATE TABLE IF NOT EXISTS jobs (id uuid);\nCREATE INDEX a ON jobs (x);",
        "CREATE INDEX CONCURRENTLY jobs_x_idx ON jobs (api_key_id);",
        "-- no-transaction\nCREATE INDEX CONCURRENTLY a ON jobs (x);\n\
         CREATE INDEX CONCURRENTLY b ON jobs (y);",
        "/* -- no-transaction */\nCREATE INDEX CONCURRENTLY a ON jobs (x);",
        "ALTER TABLE jobs ADD CONSTRAINT jobs_x_key UNIQUE (x);",
        "ALTER TABLE IF EXISTS ONLY jobs ADD PRIMARY KEY (id);",
        "ALTER TABLE jobs ADD COLUMN x int UNIQUE;",
        "ALTER TABLE jobs ADD CONSTRAINT a UNIQUE USING INDEX a_idx,\n\
         ADD CONSTRAINT b UNIQUE (y);",
        "ALTER TABLE jobs ADD CONSTRAINT a UNIQUE (x) USING INDEX TABLESPACE fast;",
        "REINDEX TABLE jobs;",
        "REINDEX INDEX jobs_key_open_carried_idx;",
    ];
    for sql in holding {
        assert!(!index_problems(sql).is_empty(), "{sql}");
    }
}

#[test]
fn an_index_on_a_table_in_use_is_built_concurrently() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let mut files: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| {
            Path::new(name)
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("sql"))
        })
        .collect();
    files.sort();
    assert!(files.len() >= LAST_RECORDED, "{files:?}");
    let mut holding = Vec::new();
    for file in &files {
        let number: usize = file[..4].parse().unwrap();
        let problems = index_problems(&std::fs::read_to_string(dir.join(file)).unwrap());
        if problems.is_empty() {
            continue;
        }
        assert!(
            number <= LAST_RECORDED,
            "migration {file}: {problems:?} (F269: build it with CREATE INDEX CONCURRENTLY, \
             alone in a file that begins with `-- no-transaction`; a build that fails leaves \
             an INVALID index that IF NOT EXISTS would keep: drop it CONCURRENTLY first)"
        );
        holding.push(file.as_str());
    }
    // The exceptions are the migrations that shipped so, no more and no
    // fewer.
    assert_eq!(holding, BUILT_WHILE_WRITES_WAIT);
}
