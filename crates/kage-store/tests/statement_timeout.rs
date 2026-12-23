//! The longest a statement of the store's may run (F365): a call that was
//! given up lets its connection go once Postgres ends its statement, and
//! what may rightly run longer is not cut.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::collections::HashMap;
use std::time::Duration;

use common::{TestDb, hold, now, seed_key};
use kage_core::config::DatabaseConfig;
use kage_core::domain::JobItemState;
use kage_core::duration::HumanDuration;
use kage_core::ids::{JobId, PersonaId, ProxyId};
use kage_core::secret::Secret;
use kage_store::repo::Deleted;
use kage_store::{Store, StoreError};
use sqlx::{Connection, PgConnection};

/// The limit most tests run under, set as an operator would set it: long
/// for a statement that waits for nothing, also on a busy machine.
const LIMIT: &str = "2s";

/// A store as the server has it, with the limit the URL's `options` name.
async fn server_store(url: &str, options: &str, connections: u32) -> Store {
    Store::connect(&DatabaseConfig {
        url: Secret::new(format!("{url}{options}")),
        max_connections: connections,
        connect_timeout: HumanDuration::from_secs(20),
    })
    .await
    .unwrap()
}

async fn limited_store(db: &TestDb, connections: u32) -> Store {
    server_store(
        &db.url,
        &format!("?options[statement_timeout]={LIMIT}"),
        connections,
    )
    .await
}

async fn limit_of(store: &Store) -> String {
    sqlx::query_scalar("SHOW statement_timeout")
        .fetch_one(store.pool())
        .await
        .unwrap()
}

/// A session that holds `table` against everybody, until it is released.
async fn locked(db: &TestDb, table: &'static str) -> PgConnection {
    let mut holder = PgConnection::connect(&db.url).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "BEGIN; LOCK TABLE {table} IN ACCESS EXCLUSIVE MODE"
    )))
    .execute(&mut holder)
    .await
    .unwrap();
    holder
}

async fn release(mut holder: PgConnection) {
    sqlx::raw_sql("ROLLBACK")
        .execute(&mut holder)
        .await
        .unwrap();
}

fn sqlstate(error: &StoreError) -> Option<String> {
    match error {
        StoreError::Database(sqlx::Error::Database(database)) => {
            database.code().map(std::borrow::Cow::into_owned)
        }
        _ => None,
    }
}

#[tokio::test]
async fn every_session_has_the_limit_and_the_operators_url_may_set_another() {
    let db = TestDb::empty().await;
    let store = server_store(&db.url, "", 1).await;
    assert_eq!(limit_of(&store).await, "30s");
    for own in [
        "?options[statement_timeout]=2min",
        "?options=-c%20statement_timeout%3D2min",
        "?options=--statement-timeout%3D2min",
        "?options=-c%20Statement_Timeout%3D2min",
    ] {
        let store = server_store(&db.url, own, 1).await;
        assert_eq!(limit_of(&store).await, "2min", "{own}");
    }
    // The database's own does not count: what the connection asks for does.
    sqlx::raw_sql("ALTER DATABASE postgres SET statement_timeout = '7s'")
        .execute(db.store.pool())
        .await
        .unwrap();
    // Another option of the operator's leaves it.
    let store = server_store(&db.url, "?options[work_mem]=8MB", 1).await;
    assert_eq!(limit_of(&store).await, "30s");
}

/// Loads that were given up left every connection of the pool waiting for a
/// locked table, and whatever else asked for one waited with them.
#[tokio::test]
async fn calls_that_were_given_up_free_the_pool_while_the_table_is_still_locked() {
    let db = TestDb::migrated().await;
    let store = limited_store(&db, 4).await;
    let holder = locked(&db, "http_cookies").await;

    let mut watcher = PgConnection::connect(&db.url).await.unwrap();
    let calls: Vec<_> = (0..4)
        .map(|_| {
            let store = store.clone();
            tokio::spawn(async move {
                let nobody = ProxyId::new();
                // Asked again when a slow machine let the limit pass first.
                while store.http_cookies().list(nobody, None).await.is_err() {}
            })
        })
        .collect();
    // Each holds a connection whose statement waits, and is given up there.
    for tries in 0.. {
        assert!(tries < 6000, "the four never waited at once");
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity
             WHERE wait_event_type = 'Lock' AND application_name LIKE 'kage %'",
        )
        .fetch_one(&mut watcher)
        .await
        .unwrap();
        if waiting == 4 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    for call in &calls {
        call.abort();
    }
    // Fails with `PoolTimedOut` when none of the four comes back.
    assert_eq!(store.proxies().list_live(None).await.unwrap(), Vec::new());

    // Who waits is told of a database that cannot run it now.
    let error = store
        .http_cookies()
        .list(ProxyId::new(), None)
        .await
        .unwrap_err();
    assert_eq!(sqlstate(&error).as_deref(), Some("57014"), "{error}");
    assert!(error.is_connection());

    release(holder).await;
    store
        .http_cookies()
        .list(ProxyId::new(), None)
        .await
        .unwrap();
}

/// A migration may take longer than any limit, its wait for another's
/// included, and its connection serves nothing after it.
#[tokio::test]
async fn a_migration_is_not_cut() {
    let db = TestDb::migrated().await;
    let store = limited_store(&db, 1).await;
    let mut watcher = PgConnection::connect(&db.url).await.unwrap();
    let holder = locked(&db, "_sqlx_migrations").await;

    let migrating = tokio::spawn({
        let store = store.clone();
        async move { store.migrate().await }
    });
    // Until it has waited for longer than the limit, or was cut.
    for tries in 0.. {
        assert!(tries < 6000, "the migration never waited");
        let waited: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE wait_event_type = 'Lock' \
             AND application_name LIKE 'kage %' \
             AND clock_timestamp() - query_start > interval '3 s')",
        )
        .fetch_one(&mut watcher)
        .await
        .unwrap();
        if waited || migrating.is_finished() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    release(holder).await;
    migrating.await.unwrap().unwrap();
    assert_eq!(limit_of(&store).await, LIMIT);
}

/// What a sweep or the end of a job writes has no size a limit could be
/// chosen for: each takes longer here than the limit, and is not cut.
#[tokio::test]
async fn work_without_a_bound_is_not_cut() {
    let db = TestDb::migrated().await;
    let store = limited_store(&db, 1).await;
    let key = seed_key(&store).await;
    let (ended, open) = (JobId::new(), JobId::new());
    for (job, state) in [(ended, "succeeded"), (open, "queued")] {
        sqlx::query(
            "INSERT INTO jobs (id, api_key_id, kind, state, spec, items_total, created_at, \
             finished_at) VALUES ($1, $2, 'batch', $3, '{}', 1, now() - interval '2 days', \
             CASE WHEN $3 = 'queued' THEN NULL ELSE now() - interval '1 day' END)",
        )
        .bind(job.as_uuid())
        .bind(key.id.as_uuid())
        .bind(state)
        .execute(store.pool())
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO job_items (id, job_id, seq, state, input, created_at) \
         VALUES (gen_random_uuid(), $1, 0, 'queued', '{}', now())",
    )
    .bind(open.as_uuid())
    .execute(store.pool())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO requests (id, url, method, domain, render, spec, created_at, finished_at) \
         VALUES (gen_random_uuid(), 'https://a.example/', 'GET', 'a.example', 'http', '{}', \
         now() - interval '1 day', now())",
    )
    .execute(store.pool())
    .await
    .unwrap();
    let lease = hold(&store, open, now()).await;
    sqlx::raw_sql(
        "CREATE FUNCTION slow() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN PERFORM pg_sleep(2.5); RETURN NULL; END $$;
         CREATE TRIGGER slow BEFORE DELETE ON jobs EXECUTE FUNCTION slow();
         CREATE TRIGGER slow BEFORE DELETE ON requests EXECUTE FUNCTION slow();
         CREATE TRIGGER slow BEFORE DELETE ON response_cache EXECUTE FUNCTION slow();
         CREATE TRIGGER slow BEFORE DELETE ON sessions EXECUTE FUNCTION slow();
         CREATE TRIGGER slow BEFORE DELETE ON http_assets EXECUTE FUNCTION slow();
         CREATE TRIGGER slow BEFORE UPDATE ON job_items EXECUTE FUNCTION slow();",
    )
    .execute(&db.store.pool().clone())
    .await
    .unwrap();

    let gone = store.jobs().delete_finished(now(), None).await.unwrap();
    assert_eq!(
        gone,
        Deleted {
            jobs: 1,
            ..Deleted::default()
        }
    );
    let gone = store.requests().delete_before(now(), None, false).await;
    assert_eq!(gone.unwrap(), (1, 0));
    store.response_cache().delete_expired(now()).await.unwrap();
    store.sessions().delete_expired(now()).await.unwrap();
    store.http_assets().delete_retired().await.unwrap();
    store.http_cookies().clear(None, None).await.unwrap();
    let job = store
        .job_items()
        .end_queued(lease, JobItemState::Cancelled, None, &HashMap::new(), now())
        .await
        .unwrap();
    assert_eq!(job.items_cancelled, 1);

    // The limit is back for what comes next on the connection.
    assert_eq!(limit_of(&store).await, LIMIT);
    let cut = store
        .http_assets()
        .delete_for_persona(PersonaId::new())
        .await;
    assert_eq!(sqlstate(&cut.unwrap_err()).as_deref(), Some("57014"));

    // Nor is a crawl's frontier, as long as its setting says: what cuts its
    // read is the wait for a lock.
    let holder = locked(&db, "crawl_frontier").await;
    let error = store.crawl_frontier().all(open).await.unwrap_err();
    assert_eq!(sqlstate(&error).as_deref(), Some("55P03"), "{error}");
    release(holder).await;

    // Its wait for a lock is no work, and is cut.
    let _holder = locked(&db, "sessions").await;
    let error = store.sessions().delete_expired(now()).await.unwrap_err();
    assert_eq!(sqlstate(&error).as_deref(), Some("55P03"), "{error}");
    assert!(error.is_connection());
}
