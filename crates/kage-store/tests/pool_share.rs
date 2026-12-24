//! What is written of a site's answer takes no more than its share of the
//! pool (F408): behind a lock on one table the rest of the store goes on.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{TestDb, hold, now, seed_key};
use kage_core::config::DatabaseConfig;
use kage_core::domain::JobItemState;
use kage_core::duration::HumanDuration;
use kage_core::ids::{JobId, PersonaId};
use kage_core::secret::Secret;
use kage_store::repo::Lease;
use kage_store::{Store, StoreError};
use sqlx::{Connection, PgConnection};
use tokio::task::JoinSet;

/// The pool of the default configuration, and what these writes may hold of
/// it.
const POOL: u32 = 10;
const SHARE: i64 = 7;

/// Of those, what the writes nobody waits for may hold.
const RECORDS: i64 = 4;

/// How long a renewal waits for a lock.
const PATIENCE: Duration = Duration::from_secs(1);

/// A store as the server has it, which waits a second for a connection.
async fn server_store(db: &TestDb, connections: u32) -> Store {
    Store::connect(&DatabaseConfig {
        url: Secret::new(db.url.clone()),
        max_connections: connections,
        connect_timeout: HumanDuration::from_secs(1),
    })
    .await
    .unwrap()
}

/// A session that lets nobody write `table`, until it is released.
async fn locked(db: &TestDb, table: &'static str) -> PgConnection {
    let mut holder = PgConnection::connect(&db.url).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "BEGIN; LOCK TABLE {table} IN SHARE MODE"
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

/// How many statements of the server's wait for a lock.
async fn waiting(watcher: &mut PgConnection) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM pg_stat_activity
         WHERE wait_event_type = 'Lock' AND application_name LIKE 'kage %'",
    )
    .fetch_one(watcher)
    .await
    .unwrap()
}

/// Until so many of them do.
async fn until_waiting(watcher: &mut PgConnection, count: i64) {
    for _ in 0..1000 {
        if waiting(watcher).await == count {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("never {count} at once");
}

/// A job this server works, whose lease ran out meanwhile.
async fn worked(db: &TestDb) -> Lease {
    let key = seed_key(&db.store).await;
    let job = JobId::new();
    sqlx::query(
        "INSERT INTO jobs (id, api_key_id, kind, state, spec, items_total, created_at)
         VALUES ($1, $2, 'batch', 'queued', '{}', 1, now())",
    )
    .bind(job.as_uuid())
    .bind(key.id.as_uuid())
    .execute(db.store.pool())
    .await
    .unwrap();
    hold(&db.store, job, now() - chrono::Duration::hours(2)).await
}

/// So many writes that follow a site's answer, all at once.
fn write(store: &Store, count: usize) -> JoinSet<Result<(), StoreError>> {
    (0..count)
        .map(|_| {
            let store = store.clone();
            async move {
                let scouts = store.site_scouts();
                scouts.clear("example.org", PersonaId::new()).await
            }
        })
        .collect()
}

/// As many pages as may be read at once each write of their answer, and the
/// table is locked for longer than anybody waits for a connection: none of
/// the writes fails, and neither does what needs another table.
#[tokio::test]
async fn a_lock_on_one_table_leaves_connections_for_the_rest() {
    let db = TestDb::migrated().await;
    let store = server_store(&db, POOL).await;
    let lease = worked(&db).await;
    let mut watcher = PgConnection::connect(&db.url).await.unwrap();
    let holder = locked(&db, "site_scouts").await;

    let writes = write(&store, 24);
    until_waiting(&mut watcher, SHARE).await;
    let until = now() + chrono::Duration::minutes(1);
    assert!(
        store
            .jobs()
            .renew(lease, until, PATIENCE)
            .await
            .unwrap()
            .is_some()
    );
    // Longer than a connection is waited for.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(waiting(&mut watcher).await, SHARE);
    release(holder).await;
    let ends = writes.join_all().await;
    assert!(ends.iter().all(Result::is_ok), "{ends:?}");
}

/// Records of every page wait for a locked table, and more of them for a place.
/// What others wait for is written at once: what an attempt says of its persona
/// and of its site, and who the site's scout is.
#[tokio::test]
async fn records_that_wait_leave_places_for_what_others_wait_for() {
    let db = TestDb::migrated().await;
    let store = server_store(&db, POOL).await;
    let mut watcher = PgConnection::connect(&db.url).await.unwrap();
    let persona = common::seed_persona(&db.store).await.id;
    let key = seed_key(&db.store).await;
    let holder = locked(&db, "requests").await;
    let mut records = JoinSet::new();
    for _ in 0..24 {
        let (store, request) = (store.clone(), common::request(Some(key.id)));
        records.spawn(async move { store.requests().insert_answered(&request).await });
    }
    until_waiting(&mut watcher, RECORDS).await;

    let bookings = async {
        let states = store.persona_domain_state();
        states.settle(persona, "a.example", |_| ()).await.unwrap();
        let breakers = store.domain_breakers();
        breakers.settle("a.example", now(), |_| ()).await.unwrap();
        breakers.settle_known("a.example", |_| ()).await.unwrap();
        let scouts = store.site_scouts();
        scouts.set("a.example", persona, now()).await.unwrap();
        scouts.clear("a.example", persona).await.unwrap();
    };
    tokio::time::timeout(Duration::from_secs(5), bookings)
        .await
        .expect("a booking waits behind the records");
    assert_eq!(waiting(&mut watcher).await, RECORDS);
    release(holder).await;
    for end in records.join_all().await {
        end.unwrap();
    }
}

/// Every write of a job holds the job's row, and its renewal waits for that. As
/// many jobs as there are connections, their items locked: the renewals are
/// told of it soon, one after the other, and whatever else needs a connection
/// finds one. The leases ran out: the writes under them are taken all the same.
#[tokio::test]
async fn jobs_whose_items_are_locked_leave_connections_for_the_rest() {
    let db = TestDb::migrated().await;
    let store = server_store(&db, POOL).await;
    let mut watcher = PgConnection::connect(&db.url).await.unwrap();
    let mut leases = Vec::new();
    for _ in 0..POOL {
        leases.push(worked(&db).await);
    }
    let holder = locked(&db, "job_items").await;
    let mut writes = JoinSet::new();
    for lease in leases.clone() {
        let store = store.clone();
        writes.spawn(async move {
            let (state, own) = (JobItemState::Cancelled, HashMap::new());
            let items = store.job_items();
            items.end_queued(lease, state, None, &own, now()).await
        });
    }
    until_waiting(&mut watcher, RECORDS).await;

    let until = now() + chrono::Duration::minutes(1);
    let mut renewals = JoinSet::new();
    for lease in leases.clone() {
        let store = store.clone();
        renewals.spawn(async move { store.jobs().renew(lease, until, PATIENCE).await });
    }
    until_waiting(&mut watcher, RECORDS + 1).await;
    let mut cut = 0;
    while let Some(renewed) = renewals.join_next().await {
        assert!(waiting(&mut watcher).await <= RECORDS + 1);
        assert_eq!(store.proxies().list_live(None).await.unwrap(), []);
        // The jobs whose write has no place yet are renewed at once.
        if let Err(error) = renewed.unwrap() {
            assert!(error.is_connection(), "{error}");
            cut += 1;
        }
    }
    assert_eq!(cut, RECORDS);

    release(holder).await;
    for end in writes.join_all().await {
        end.unwrap();
    }
    for lease in leases {
        let renewed = store.jobs().renew(lease, until, PATIENCE).await.unwrap();
        assert!(renewed.is_some());
    }
}

/// What this test's thread logs.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Log {
    fn lines(&self) -> Vec<String> {
        let text = String::from_utf8(self.0.lock().unwrap().clone()).unwrap();
        text.lines().map(str::to_owned).collect()
    }
}

/// However many writes wait for a place, the operator is told once, while they
/// do, and once when none does any more. A short wait is not worth a line.
#[tokio::test]
async fn a_long_wait_for_a_place_is_logged_once() {
    let log = Log::default();
    let sink = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || sink.clone())
        .with_ansi(false)
        .finish();
    let _logging = tracing::subscriber::set_default(subscriber);
    let db = TestDb::migrated().await;
    let store = server_store(&db, POOL).await;
    let mut watcher = PgConnection::connect(&db.url).await.unwrap();
    let told = |text: &str| {
        log.lines()
            .iter()
            .filter(|line| line.contains(text))
            .count()
    };
    let (waits, over) = ("waits to be written", "waits for a connection any more");

    for (long, times) in [(false, 0), (true, 1)] {
        let holder = locked(&db, "site_scouts").await;
        let writes = write(&store, 12);
        until_waiting(&mut watcher, SHARE).await;
        if long {
            for _ in 0..1000 {
                if told(waits) > 0 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            // The others have waited as long by now.
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        release(holder).await;
        for end in writes.join_all().await {
            end.unwrap();
        }
        assert_eq!(
            (told(waits), told(over)),
            (times, times),
            "{:?}",
            log.lines()
        );
    }
}

/// A write whose caller went away holds its connection until Postgres ends
/// its statement: until then nobody has its place.
#[tokio::test]
async fn a_write_that_was_given_up_keeps_its_place() {
    let db = TestDb::migrated().await;
    let store = server_store(&db, POOL).await;
    let mut watcher = PgConnection::connect(&db.url).await.unwrap();
    let holder = locked(&db, "site_scouts").await;

    let mut given_up = write(&store, 10);
    until_waiting(&mut watcher, SHARE).await;
    given_up.shutdown().await;
    let writes = write(&store, 10);
    // Each of them has asked for its place now, and with one for the last
    // connections: this read would find none.
    tokio::task::yield_now().await;
    store.proxies().list_live(None).await.unwrap();
    assert_eq!(waiting(&mut watcher).await, SHARE);
    release(holder).await;
    let ends = writes.join_all().await;
    assert!(ends.iter().all(Result::is_ok), "{ends:?}");
}

/// New requests take no place, and behind a lock on their table they hold every
/// connection for longer than one is waited for. What was read of a site is
/// written all the same, once they are done.
#[tokio::test]
async fn a_write_with_a_place_waits_for_its_connection() {
    let db = TestDb::migrated().await;
    let store = server_store(&db, POOL).await;
    let mut watcher = PgConnection::connect(&db.url).await.unwrap();
    let key = seed_key(&db.store).await;
    let holder = locked(&db, "requests").await;
    let mut requests = JoinSet::new();
    for _ in 0..POOL {
        let (store, request) = (store.clone(), common::request(Some(key.id)));
        requests.spawn(async move { store.requests().insert(&request).await });
    }
    until_waiting(&mut watcher, i64::from(POOL)).await;

    let writes = write(&store, 3);
    tokio::time::sleep(Duration::from_millis(2500)).await;
    release(holder).await;
    let ends = writes.join_all().await;
    assert!(ends.iter().all(Result::is_ok), "{ends:?}");
    assert!(requests.join_all().await.iter().all(Result::is_ok));
}

/// A write that waits for a place has no limit of its own, but a store that
/// is fenced lets nothing wait (F267).
#[tokio::test]
async fn a_fence_ends_the_wait_for_a_place() {
    let db = TestDb::migrated().await;
    let store = server_store(&db, POOL).await;
    let mut watcher = PgConnection::connect(&db.url).await.unwrap();
    let _holder = locked(&db, "site_scouts").await;
    let _held = write(&store, 7);
    until_waiting(&mut watcher, SHARE).await;

    let waits = write(&store, 5);
    tokio::task::yield_now().await;
    store.fence();
    let ends = tokio::time::timeout(Duration::from_secs(10), waits.join_all()).await;
    for end in ends.expect("a write still waits for a place") {
        let error = end.unwrap_err();
        assert!(matches!(
            error,
            StoreError::Database(sqlx::Error::PoolClosed)
        ));
    }
}

/// The smallest pool there is has a place too.
#[tokio::test]
async fn a_pool_of_one_connection_writes_one_after_the_other() {
    let db = TestDb::migrated().await;
    let store = server_store(&db, 1).await;
    let ends = write(&store, 10).join_all().await;
    assert!(ends.iter().all(Result::is_ok), "{ends:?}");
}
