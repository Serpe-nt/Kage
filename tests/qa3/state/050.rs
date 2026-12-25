// try: twenty times four `migrate` at once on an empty database, then two `ServerLock::take` at once
// crate: kage-store
// limit: 10m
//! Each round has an empty database of its own on one Postgres. A `migrate`
//! here is what `kage migrate` does: a store of its own, the state, the
//! migrations, the state again. The numbers are those of the sentences in
//! [`SENTENCES`].
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout,
    missing_docs
)]

mod common;

use std::time::{Duration, Instant};

use common::TestDb;
use kage_core::config::DatabaseConfig;
use kage_core::duration::HumanDuration;
use kage_core::secret::Secret;
use kage_store::{ServerLock, Store};

const ROUNDS: usize = 20;
/// The tables of spec §18.
const TABLES: i64 = 26;
const HANG: Duration = Duration::from_secs(60);
const AT_ONCE: Duration = Duration::from_secs(5);

const SENTENCES: [&str; 9] = [
    "each of four migrate at once ends without an error",
    "none of the four hangs (60 s)",
    "the schema is there once: one row, version 37, successful, and 26 tables",
    "the database is one to read, and one more migrate changes nothing",
    "of two take at once exactly one gets the lock",
    "the other is told that another holds it (none, not an error)",
    "the refusal comes at once (5 s) while the one holds the lock",
    "exactly one session of the database holds an advisory lock, the holder's",
    "once the holder is gone the next take gets the lock at once",
];

#[derive(Default)]
struct Tally {
    checked: [u32; 9],
    failed: Vec<(usize, String)>,
}

impl Tally {
    fn check(&mut self, sentence: usize, held: bool, round: usize, seen: impl FnOnce() -> String) {
        self.checked[sentence - 1] += 1;
        if !held {
            let seen = format!("round {round}: {}", seen());
            println!("  sentence {sentence} did not hold, {seen}");
            self.failed.push((sentence, seen));
        }
    }
}

async fn server(url: &str) -> Store {
    Store::connect(&DatabaseConfig {
        url: Secret::new(url),
        max_connections: 2,
        connect_timeout: HumanDuration::from_secs(10),
    })
    .await
    .unwrap()
}

/// What `kage migrate` does. `Ok(true)`: it saw the database still to migrate.
async fn migrate_once(store: &Store) -> Result<bool, String> {
    let before = store
        .migration_status()
        .await
        .map_err(|error| format!("the state before: {error:?}"))?;
    store
        .migrate()
        .await
        .map_err(|error| format!("migrate: {error} ({error:?})"))?;
    let after = store
        .migration_status()
        .await
        .map_err(|error| format!("the state after: {error:?}"))?;
    if !after.is_clean() {
        return Err(format!("not clean afterwards: {after:?}"));
    }
    Ok(!before.pending().is_empty())
}

/// `None` when it did not end within [`HANG`].
async fn timed_migrate(store: &Store) -> Option<Result<bool, String>> {
    tokio::time::timeout(HANG, migrate_once(store)).await.ok()
}

/// The take, `None` when it did not end within 15 s, and how long it took.
async fn timed_take(store: &Store) -> (Option<Result<Option<ServerLock>, String>>, Duration) {
    let begun = Instant::now();
    let got = tokio::time::timeout(Duration::from_secs(15), ServerLock::take(store))
        .await
        .ok()
        .map(|taken| taken.map_err(|error| format!("{error:?}")));
    (got, begun.elapsed())
}

/// The rows of sqlx's own table, and how many other tables there are.
async fn schema(store: &Store) -> Result<(Vec<(i64, bool, String)>, i64), String> {
    let rows: Vec<(i64, bool, String)> = sqlx::query_as(
        "SELECT version, success, installed_on::text FROM _sqlx_migrations ORDER BY version",
    )
    .fetch_all(store.pool())
    .await
    .map_err(|error| format!("{error:?}"))?;
    let tables: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM information_schema.tables
         WHERE table_schema = 'public' AND table_name <> '_sqlx_migrations'",
    )
    .fetch_one(store.pool())
    .await
    .map_err(|error| format!("{error:?}"))?;
    Ok((rows, tables))
}

/// What the database's sessions do, for a `migrate` that hangs.
async fn sessions(store: &Store) -> String {
    let rows: Result<Vec<(i32, String)>, _> = sqlx::query_as(
        "SELECT pid, concat_ws(' | ', state, wait_event_type, wait_event, left(query, 120))
         FROM pg_stat_activity WHERE datname = current_database() ORDER BY pid",
    )
    .fetch_all(store.pool())
    .await;
    format!("{rows:?}")
}

#[tokio::test]
async fn two_that_start_at_the_same_moment() {
    let db = TestDb::empty().await;
    let (address, _) = db.url.rsplit_once('/').unwrap();
    let mut tally = Tally::default();
    let mut overlapped = 0;
    let mut winners = [0, 0];

    for round in 1..=ROUNDS {
        let name = format!("qa3_050_{round}");
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}")))
            .execute(db.store.pool())
            .await
            .unwrap();
        let url = format!("{address}/{name}");
        let stores = [
            server(&url).await,
            server(&url).await,
            server(&url).await,
            server(&url).await,
        ];

        let begun = Instant::now();
        let (a, b, c, d) = tokio::join!(
            timed_migrate(&stores[0]),
            timed_migrate(&stores[1]),
            timed_migrate(&stores[2]),
            timed_migrate(&stores[3]),
        );
        let migrated_in = begun.elapsed();
        let ends = [a, b, c, d];
        let saw_pending = ends
            .iter()
            .filter(|end| matches!(end, Some(Ok(true))))
            .count();
        overlapped += usize::from(saw_pending >= 2);
        let hung = ends.iter().any(Option::is_none);
        for (which, end) in ends.into_iter().enumerate() {
            tally.check(2, end.is_some(), round, || {
                format!("migrate {which} still ran after {HANG:?}")
            });
            if let Some(end) = end {
                tally.check(1, end.is_ok(), round, || {
                    format!("migrate {which}: {}", end.clone().unwrap_err())
                });
            }
        }
        if hung {
            println!("  the sessions of {name}: {}", sessions(&stores[0]).await);
            println!("  the rounds end here: the next would wait as long");
            break;
        }

        let made = schema(&stores[0]).await;
        tally.check(
            3,
            matches!(&made, Ok((rows, TABLES)) if matches!(rows.as_slice(), [(37, true, _)])),
            round,
            || format!("rows and tables: {made:?}"),
        );
        let again = timed_migrate(&stores[0]).await;
        let after = schema(&stores[0]).await;
        let keys: Result<i64, _> = sqlx::query_scalar("SELECT count(*) FROM api_keys")
            .fetch_one(stores[0].pool())
            .await;
        tally.check(
            4,
            again == Some(Ok(false)) && after == made && matches!(keys, Ok(0)),
            round,
            || format!("one more: {again:?}; then {after:?}; keys: {keys:?}"),
        );

        let (first, second) = tokio::join!(timed_take(&stores[0]), timed_take(&stores[1]));
        let mut held = Vec::new();
        let mut refused = 0;
        let mut other = Vec::new();
        let mut times = Vec::new();
        for (which, (got, took)) in [first, second].into_iter().enumerate() {
            times.push(took);
            match got {
                Some(Ok(Some(lock))) => {
                    winners[which] += 1;
                    held.push(lock);
                }
                Some(Ok(None)) => {
                    refused += 1;
                    tally.check(7, took < AT_ONCE, round, || {
                        format!("take {which} was refused after {took:?}")
                    });
                }
                Some(Err(error)) => other.push(format!("take {which}: {error}")),
                None => {
                    tally.check(7, false, round, || {
                        format!("take {which} still ran after {took:?}")
                    });
                    other.push(format!("take {which}: no answer after {took:?}"));
                }
            }
        }
        tally.check(5, held.len() == 1, round, || {
            format!("{} hold the lock; {other:?}", held.len())
        });
        tally.check(6, refused == 1 && other.is_empty(), round, || {
            format!("{refused} refused; {other:?}")
        });

        if let Some(mut lock) = held.pop() {
            let holds = lock.held().await.map_err(|error| format!("{error:?}"));
            let pids: Result<Vec<i32>, _> = sqlx::query_scalar(
                "SELECT pid FROM pg_locks WHERE locktype = 'advisory'
                 AND database = (SELECT oid FROM pg_database WHERE datname = current_database())",
            )
            .fetch_all(stores[2].pool())
            .await;
            let pid = lock.pid();
            tally.check(
                8,
                matches!(holds, Ok(true)) && matches!(&pids, Ok(pids) if pids == &[pid]),
                round,
                || format!("holder {pid} holds: {holds:?}; advisory locks of: {pids:?}"),
            );

            // Every other round the holder lets go, else its connection is
            // only closed, as a killed server's is.
            let clean = round % 2 == 0;
            let gone = if clean {
                lock.release().await.map_err(|error| format!("{error:?}"))
            } else {
                drop(lock);
                Ok(())
            };
            let begun = Instant::now();
            let mut asks = 0;
            let next = loop {
                asks += 1;
                match ServerLock::take(&stores[1]).await {
                    Ok(None) if begun.elapsed() < AT_ONCE => {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    end => break end.map_err(|error| format!("{error:?}")),
                }
            };
            let took = begun.elapsed();
            tally.check(
                9,
                gone.is_ok() && matches!(next, Ok(Some(_))) && (!clean || asks == 1),
                round,
                || {
                    let got = next.as_ref().map(Option::is_some);
                    format!("released: {clean} ({gone:?}); taken: {got:?} after {asks} asks, {took:?}")
                },
            );
            println!(
                "round {round}: migrate {migrated_in:?} ({saw_pending} of 4 saw it empty); \
                 take {times:?}; next after {took:?}, {asks} asks, released: {clean}"
            );
        }
        for store in &stores {
            store.close().await;
        }
    }

    println!(
        "four migrate overlapped in {overlapped} of {ROUNDS} rounds; the lock went to the first \
         {} times, to the second {} times",
        winners[0], winners[1]
    );
    for (index, text) in SENTENCES.iter().enumerate() {
        let sentence = index + 1;
        let checked = tally.checked[index];
        let failed = tally.failed.iter().filter(|(n, _)| *n == sentence).count();
        if checked == 0 {
            println!("NOT MET {sentence}. {text}: never looked at");
        } else if failed == 0 {
            println!("PASS {sentence}. {text} ({checked} looks)");
        } else {
            println!("FAIL {sentence}. {text}: {failed} of {checked} looks");
        }
    }
    assert!(tally.failed.is_empty(), "{:#?}", tally.failed);
    if overlapped == 0 {
        println!("NOT MET no two migrate ever saw the database empty together");
        std::process::exit(4);
    }
}
