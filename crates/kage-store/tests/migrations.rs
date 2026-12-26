//! The migrations: they apply from an empty database, applying them again
//! changes nothing, a database of a release before 3.0.0 and one without the
//! record of its tables are refused as they are, the schema they build is the
//! one spec §18 lists, and a migration builds an index on a table in use
//! without holding its writes.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::collections::BTreeSet;
use std::path::Path;

use common::TestDb;
use kage_core::config::Config;
use kage_store::{Store, StoreError};

/// Every table spec §18 names.
const SPEC_TABLES: [&str; 26] = [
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
    "selftest_runs",
    "sessions",
    "site_exits",
    "site_scouts",
    "webhook_attempts",
    "webhook_deliveries",
];

/// The first migration there is. Those of the releases before 3.0.0 went up to
/// 24, and those `main` had after them to 36.
const FIRST: i64 = 37;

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
    assert!(!before.is_of_an_older_release());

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
    // Versions are consecutive from the first schema of 3.0.0, so none was
    // skipped or renumbered.
    let versions: Vec<i64> = after
        .migrations
        .iter()
        .map(|migration| migration.version)
        .collect();
    let expected: Vec<i64> = (FIRST..).take(versions.len()).collect();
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
    sqlx::query("UPDATE _sqlx_migrations SET checksum = '\\x00' WHERE version = $1")
        .bind(FIRST)
        .execute(db.store.pool())
        .await
        .unwrap();
    let modified = db.store.migration_status().await.unwrap();
    assert_eq!(modified.modified(), [FIRST]);
    assert!(!modified.is_clean());
    // Running the migrations refuses to continue on top of it.
    assert!(matches!(
        db.store.migrate().await,
        Err(StoreError::Migrate(_))
    ));
}

/// A database of 2.x: nothing of it is touched, and what is said tells to start
/// with an empty one.
#[tokio::test]
async fn a_database_of_before_3_0_is_refused_as_it_is() {
    let db = TestDb::empty().await;
    // sqlx's own table with the 24 versions of 2.2.1, and a table of Kage's.
    sqlx::raw_sql(
        "CREATE TABLE _sqlx_migrations (
             version BIGINT PRIMARY KEY,
             description TEXT NOT NULL,
             installed_on TIMESTAMPTZ NOT NULL DEFAULT now(),
             success BOOLEAN NOT NULL,
             checksum BYTEA NOT NULL,
             execution_time BIGINT NOT NULL
         );
         INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time)
         SELECT version, 'of 2.2.1', true, '\\x00', 0 FROM generate_series(1, 24) AS version;
         CREATE TABLE jobs (id bigint PRIMARY KEY);
         INSERT INTO jobs VALUES (7);",
    )
    .execute(db.store.pool())
    .await
    .unwrap();

    let status = db.store.migration_status().await.unwrap();
    assert!(status.is_of_an_older_release());
    assert!(!status.is_clean());
    let refused = db.store.migrate().await.unwrap_err();

    assert!(matches!(refused, StoreError::OlderRelease), "{refused}");
    assert!(
        refused.to_string().contains("start with an empty database"),
        "{refused}"
    );
    assert_eq!(tables(&db.store).await, ["jobs"]);
    assert_eq!(applied_count(&db.store).await, 24);
    let kept: Vec<i64> = sqlx::query_scalar("SELECT id FROM jobs")
        .fetch_all(db.store.pool())
        .await
        .unwrap();
    assert_eq!(kept, [7]);
}

/// F588: tables of Kage's names that no migration of its record made. They
/// stay as they are, no record is begun, and what is said helps.
#[tokio::test]
async fn tables_without_the_record_of_their_migration_are_refused_as_they_are() {
    // Another program's `jobs`, in a database that never had a record.
    let shared = TestDb::empty().await;
    sqlx::raw_sql(
        "CREATE TABLE jobs (id bigint PRIMARY KEY);
         INSERT INTO jobs VALUES (7);
         CREATE TABLE notes (id bigint PRIMARY KEY);",
    )
    .execute(shared.store.pool())
    .await
    .unwrap();

    let refused = shared.store.migrate().await.unwrap_err();

    assert!(
        matches!(&refused, StoreError::TablesInTheWay(names) if names.as_slice() == ["jobs"]),
        "{refused}"
    );
    assert!(
        refused.to_string().contains("start with an empty database"),
        "{refused}"
    );
    let status = shared.store.migration_status().await.unwrap();
    assert_eq!(status.in_the_way, ["jobs"]);
    assert_eq!(tables(&shared.store).await, ["jobs", "notes"]);
    let recorded: bool = sqlx::query_scalar("SELECT to_regclass('_sqlx_migrations') IS NOT NULL")
        .fetch_one(shared.store.pool())
        .await
        .unwrap();
    assert!(!recorded);
    // A table of any other name is in nobody's way.
    sqlx::raw_sql("DROP TABLE jobs")
        .execute(shared.store.pool())
        .await
        .unwrap();
    shared.store.migrate().await.unwrap();
    let whole = shared.store.migration_status().await.unwrap();
    assert!(whole.is_clean() && whole.in_the_way.is_empty(), "{whole:?}");

    // Kage's own, whose record was emptied.
    sqlx::raw_sql("DELETE FROM _sqlx_migrations")
        .execute(shared.store.pool())
        .await
        .unwrap();
    let refused = shared.store.migrate().await.unwrap_err();
    assert!(
        matches!(&refused, StoreError::TablesInTheWay(names) if names.len() == SPEC_TABLES.len()),
        "{refused}"
    );
    assert_eq!(applied_count(&shared.store).await, 0);
}

/// The indexes of the tables that every fetch, every job or its pages, every
/// alert or every admin call writes to, each with what it is there for:
/// whoever adds one names the query it serves (F590).
const INDEXES_OF_BUSY_TABLES: [(&str, &str); 29] = [
    ("attempts_pkey", "a row's name"),
    ("attempts_request_id_n_key", "the attempts of a request"),
    ("audit_events_at_idx", "the trail's retention"),
    ("audit_events_pkey", "the trail, newest first"),
    (
        "bandwidth_usage_hour_persona_domain_egress",
        "an hour's count, the budget and the retention",
    ),
    ("crawl_frontier_job_seq_key", "a crawl's entries in order"),
    ("crawl_frontier_pkey", "a row's name"),
    ("crawl_frontier_url_key_idx", "one entry per address"),
    (
        "health_events_at_idx",
        "an alert of the term, the retention",
    ),
    ("health_events_pkey", "a row's name"),
    ("job_items_job_id_seq_key", "a job's items in order"),
    ("job_items_open_site_idx", "what is open, by site"),
    ("job_items_pkey", "a row's name"),
    ("job_items_queued_idx", "what ends with its job"),
    ("job_items_request_idx", "the item of a request"),
    ("jobs_api_key_id_idempotency_key_key", "one job per key"),
    ("jobs_finished_idx", "the retention of jobs"),
    ("jobs_key_created_idx", "a key's jobs, newest first"),
    ("jobs_key_open_carried_idx", "a key's fetches carried on"),
    ("jobs_open_idx", "the jobs a worker may claim"),
    ("jobs_pkey", "a row's name"),
    ("requests_created_idx", "the retention of results"),
    ("requests_job_idx", "the requests of a job that goes"),
    ("requests_key_created_idx", "a key's pages of today"),
    ("requests_pkey", "a row's name"),
    ("results_pkey", "a row's name"),
    ("results_request_id_key", "the result of a request"),
    ("selftest_runs_persona_idx", "a persona's latest runs"),
    ("selftest_runs_pkey", "a row's name"),
];

/// F590: an index that no query uses costs a write for every row.
#[tokio::test]
async fn a_busy_table_has_only_the_indexes_something_uses() {
    let db = TestDb::migrated().await;
    let found: Vec<String> = sqlx::query_scalar(
        "SELECT indexname::text FROM pg_indexes
         WHERE schemaname = 'public'
           AND tablename IN ('attempts', 'audit_events', 'bandwidth_usage', 'crawl_frontier',
                             'health_events', 'job_items', 'jobs', 'requests', 'results',
                             'selftest_runs')
         ORDER BY indexname COLLATE \"C\"",
    )
    .fetch_all(db.store.pool())
    .await
    .unwrap();

    assert_eq!(found, INDEXES_OF_BUSY_TABLES.map(|(name, _)| name));
}

/// A row that goes takes or changes those that point at it: without an index
/// on their column each delete reads their whole table (F381, F590). These
/// are the tables whose rows Kage deletes and others point at.
#[tokio::test]
async fn what_points_at_a_row_that_is_deleted_is_found_by_an_index() {
    let db = TestDb::migrated().await;
    let pointing = |without_index: bool| {
        let db = &db;
        async move {
            sqlx::query_scalar::<_, String>(
                "SELECT con.conrelid::regclass::text || '.' || att.attname
                 FROM pg_constraint con
                 JOIN pg_attribute att
                   ON att.attrelid = con.conrelid AND att.attnum = con.conkey[1]
                 WHERE con.contype = 'f'
                   AND con.confrelid IN ('jobs'::regclass, 'requests'::regclass,
                                         'results'::regclass, 'webhook_deliveries'::regclass)
                   AND NOT ($1 AND EXISTS (
                       SELECT 1 FROM pg_index idx
                       WHERE idx.indrelid = con.conrelid AND idx.indkey[0] = con.conkey[1]
                         AND (idx.indpred IS NULL
                              OR pg_get_expr(idx.indpred, idx.indrelid)
                                 = '(' || att.attname || ' IS NOT NULL)')))
                 ORDER BY 1",
            )
            .bind(without_index)
            .fetch_all(db.store.pool())
            .await
            .unwrap()
        }
    };

    assert_eq!(pointing(false).await.len(), 9);
    assert_eq!(pointing(true).await, Vec::<String>::new());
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
    assert_ne!(files, Vec::<String>::new());
    for file in &files {
        let problems = index_problems(&std::fs::read_to_string(dir.join(file)).unwrap());
        assert!(
            problems.is_empty(),
            "migration {file}: {problems:?} (F269: build it with CREATE INDEX CONCURRENTLY, \
             alone in a file that begins with `-- no-transaction`; a build that fails leaves \
             an INVALID index that IF NOT EXISTS would keep: drop it CONCURRENTLY first)"
        );
    }
}
