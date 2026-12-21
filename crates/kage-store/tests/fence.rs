//! A server that may no longer hold its database's lock (ADR 0005): its
//! store is fenced and writes nothing more, its sessions are ended on its
//! way out, and a session of its own that stopped answering is taken back
//! from (QA round four lock-01, lock-02, lock-04).

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::time::{Duration, Instant};

use common::{TestDb, proxy};
use kage_core::config::DatabaseConfig;
use kage_core::duration::HumanDuration;
use kage_core::secret::Secret;
use kage_store::{APPLICATION_NAME_PREFIX, SERVER_LOCK, ServerLock, Store};
use sqlx::postgres::PgPoolOptions;

/// A server's store over `url`, its sessions named as `kage serve` names
/// them.
async fn server_store(url: &str, connections: u32) -> Store {
    Store::connect(&DatabaseConfig {
        url: Secret::new(url),
        max_connections: connections,
        connect_timeout: HumanDuration::from_secs(10),
    })
    .await
    .unwrap()
}

/// How many proxies the database holds, asked over a pool of the test's.
async fn proxies(url: &str) -> i64 {
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(url)
        .await
        .unwrap();
    let count = sqlx::query_scalar("SELECT count(*) FROM proxies")
        .fetch_one(&pool)
        .await
        .unwrap();
    pool.close().await;
    count
}

/// The session that holds the server lock, asked over a pool of the
/// test's.
async fn holder(url: &str) -> Option<i32> {
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(url)
        .await
        .unwrap();
    let pid = sqlx::query_scalar(
        "SELECT pid FROM pg_locks WHERE locktype = 'advisory' AND granted AND objsubid = 1 \
         AND ((classid::bigint << 32) | objid::bigint) = $1",
    )
    .bind(SERVER_LOCK)
    .fetch_optional(&pool)
    .await
    .unwrap();
    pool.close().await;
    pid
}

/// QA round four lock-01: once a server decided that it may no longer hold
/// its lock, nothing it writes reaches the database. A write asked for
/// after the fence, and one that waited for a connection when the fence
/// came, are refused at once, whatever the network does afterwards.
#[tokio::test]
async fn a_fenced_store_writes_nothing_and_refuses_at_once() {
    let db = TestDb::migrated().await;
    let store = server_store(&db.url, 1).await;
    assert!(!store.fenced());
    store.proxies().insert(&proxy("before")).await.unwrap();

    // The pool's one connection is busy: the next write waits for it.
    let mut busy = store.pool().acquire().await.unwrap();
    let waiting = {
        let store = store.clone();
        tokio::spawn(async move { store.proxies().insert(&proxy("waited")).await })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!waiting.is_finished());

    let fenced_at = Instant::now();
    store.fence();
    assert!(store.fenced());
    // Every clone is fenced with it.
    assert!(store.clone().fenced());
    assert!(waiting.await.unwrap().is_err());
    assert!(store.proxies().insert(&proxy("after")).await.is_err());
    assert!(
        fenced_at.elapsed() < Duration::from_secs(1),
        "{:?}",
        fenced_at.elapsed()
    );
    // The connection in use is not used again once it is given back.
    sqlx::query("SELECT 1").execute(&mut *busy).await.unwrap();
    drop(busy);
    assert!(store.proxies().insert(&proxy("again")).await.is_err());
    assert_eq!(proxies(&db.url).await, 1);
    // Fencing twice changes nothing.
    store.fence();
    assert!(store.fenced());
}

/// QA round four lock-02: a server that stopped for its lock ends its own
/// sessions on its way out, the lock's among them, and a statement of its
/// still under way: the next server takes the lock at once, instead of
/// being told for up to a minute that another server runs.
#[tokio::test]
async fn a_server_ends_its_own_sessions_and_the_next_takes_the_lock_at_once() {
    let db = TestDb::migrated().await;
    let store = server_store(&db.url, 2).await;
    let name = store.application_name().unwrap();
    assert!(name.starts_with(APPLICATION_NAME_PREFIX), "{name}");
    // Two servers' stores are told apart.
    let other = server_store(&db.url, 1).await;
    assert_ne!(other.application_name().unwrap(), name);
    other.proxies().insert(&proxy("other")).await.unwrap();
    let theirs = sessions_of(&db.url, &other.application_name().unwrap()).await;
    let first = *theirs.first().expect("the other server has a session");

    let lock = ServerLock::take(&store).await.unwrap().unwrap();
    assert_eq!(holder(&db.url).await, Some(lock.pid()));
    // A statement that runs on, as one a cut network held up would.
    let under_way = {
        let store = store.clone();
        tokio::spawn(async move {
            sqlx::query("SELECT pg_sleep(60)")
                .execute(store.pool())
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    store.fence();
    // The process cannot close the lock's connection: it is left as the
    // network left it.
    std::mem::forget(lock);

    let ended = store
        .end_own_sessions(Duration::from_secs(3))
        .await
        .unwrap();
    assert!(ended >= 2, "{ended}");
    assert!(under_way.await.unwrap().is_err());
    let mut next = None;
    for _ in 0..20 {
        next = ServerLock::take(&other).await.unwrap();
        if next.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let next = next.expect("the next server takes the lock at once");
    assert_eq!(holder(&db.url).await, Some(next.pid()));
    // Another server's sessions are not this one's to end.
    let after = sessions_of(&db.url, &other.application_name().unwrap()).await;
    assert!(after.contains(&first), "{first} {after:?}");
    for pid in &theirs {
        assert!(after.contains(pid), "{theirs:?} {after:?}");
    }
}

/// The backends of the sessions named `name`.
async fn sessions_of(url: &str, name: &str) -> Vec<i32> {
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(url)
        .await
        .unwrap();
    let pids = sqlx::query_scalar("SELECT pid FROM pg_stat_activity WHERE application_name = $1")
        .bind(name)
        .fetch_all(&pool)
        .await
        .unwrap();
    pool.close().await;
    pids
}

/// A store whose sessions carry no name of its own does not end anyone's.
#[tokio::test]
async fn a_store_without_a_name_of_its_own_ends_no_session() {
    let db = TestDb::empty().await;
    assert_eq!(db.store.application_name(), None);
    assert!(
        db.store
            .end_own_sessions(Duration::from_secs(3))
            .await
            .is_err()
    );
}

/// QA round four lock-04: the session that holds a server's lock stopped
/// answering it (a look sent into a cut network, which the network then
/// held up), though the database answers again. The server takes the lock
/// back on a new connection, ending its own old session; before, a new
/// connection found the lock held by that very session and took it for
/// another server's.
#[tokio::test]
async fn a_lock_held_by_the_servers_own_silent_session_is_taken_back() {
    let db = TestDb::migrated().await;
    let store = server_store(&db.url, 2).await;
    let mut old = ServerLock::take(&store).await.unwrap().unwrap();
    let stale = old.pid();
    // A new connection alone finds the lock held.
    assert!(ServerLock::take(&store).await.unwrap().is_none());

    let mut back = ServerLock::take_back(&store, stale)
        .await
        .unwrap()
        .expect("its own session's lock is taken back");
    assert_ne!(back.pid(), stale);
    assert!(back.held().await.unwrap());
    assert_eq!(holder(&db.url).await, Some(back.pid()));
    // The old session is gone.
    assert!(old.held().await.is_err());

    // Taking back a lock that nobody holds takes it.
    back.release().await.unwrap();
    let free = ServerLock::take_back(&store, stale)
        .await
        .unwrap()
        .expect("a free lock is taken");
    assert_eq!(holder(&db.url).await, Some(free.pid()));
}

/// Another server's lock is never taken back: the server that asks finds
/// it taken, and the other's session lives on.
#[tokio::test]
async fn another_servers_lock_is_left_alone() {
    let db = TestDb::migrated().await;
    let ours = server_store(&db.url, 2).await;
    let theirs = server_store(&db.url, 2).await;
    let mine = ServerLock::take(&ours).await.unwrap().unwrap();
    let stale = mine.pid();
    mine.release().await.unwrap();
    let mut other = ServerLock::take(&theirs).await.unwrap().unwrap();

    assert!(ServerLock::take_back(&ours, stale).await.unwrap().is_none());
    // Nor when its session has the very backend number this server's had
    // (Postgres gives a number again once its session is gone): the
    // session is not of this process's.
    assert!(
        ServerLock::take_back(&ours, other.pid())
            .await
            .unwrap()
            .is_none()
    );
    assert!(other.held().await.unwrap());
    assert_eq!(holder(&db.url).await, Some(other.pid()));
}

/// Review of #98: an advisory lock is a database's. Two servers on two
/// databases of one Postgres each hold their own lock, and a server that
/// takes its own back never takes the other database's for another
/// server of its own (it stopped as "another kage server is running").
#[tokio::test]
async fn a_server_of_another_database_on_the_same_postgres_is_not_this_ones() {
    let db = TestDb::migrated().await;
    sqlx::query("CREATE DATABASE second")
        .execute(db.store.pool())
        .await
        .unwrap();
    let (server, _) = db.url.rsplit_once('/').unwrap();
    let second_url = format!("{server}/second");
    let here = server_store(&db.url, 2).await;
    let there = server_store(&second_url, 2).await;
    let mut theirs = ServerLock::take(&there).await.unwrap().unwrap();
    // Each database has its own lock.
    let mine = ServerLock::take(&here).await.unwrap().unwrap();
    let stale = mine.pid();
    mine.release().await.unwrap();

    let mut back = ServerLock::take_back(&here, stale)
        .await
        .unwrap()
        .expect("the other database's lock is not this one's");
    assert!(back.held().await.unwrap());
    assert!(theirs.held().await.unwrap());
}

/// Review of #98: a session of this process's that holds the lock under
/// another backend number than the one it last knew (one an earlier take
/// left behind when the network was cut) is still this process's: its
/// name says so.
#[tokio::test]
async fn a_session_of_ours_under_another_backend_is_taken_back() {
    let db = TestDb::migrated().await;
    let store = server_store(&db.url, 2).await;
    let mut left = ServerLock::take(&store).await.unwrap().unwrap();
    let left_pid = left.pid();
    let mut back = ServerLock::take_back(&store, left_pid + 100_000)
        .await
        .unwrap()
        .expect("a session of ours, whatever its backend");
    assert_ne!(back.pid(), left_pid);
    assert!(back.held().await.unwrap());
    assert!(left.held().await.is_err());
}

/// Review of #98: the fence stops new statements, not a transaction that
/// was under way on a connection in use. Ending the server's own sessions
/// rolls it back: nothing of it commits after the decision.
#[tokio::test]
async fn a_transaction_under_way_when_the_fence_came_is_rolled_back() {
    let db = TestDb::migrated().await;
    sqlx::query("CREATE TABLE under_way (n int)")
        .execute(db.store.pool())
        .await
        .unwrap();
    let store = server_store(&db.url, 2).await;
    let mut transaction = store.pool().begin().await.unwrap();
    sqlx::query("INSERT INTO under_way VALUES (1)")
        .execute(&mut *transaction)
        .await
        .unwrap();
    store.fence();
    // The fence alone leaves it be: the connection was in use.
    sqlx::query("INSERT INTO under_way VALUES (2)")
        .execute(&mut *transaction)
        .await
        .unwrap();
    let ended = store
        .end_own_sessions(Duration::from_secs(3))
        .await
        .unwrap();
    assert!(ended >= 1, "{ended}");
    assert!(transaction.commit().await.is_err());
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM under_way")
        .fetch_one(db.store.pool())
        .await
        .unwrap();
    assert_eq!(left, 0);
}

/// Third check of #98: a pool whose sessions carry no name of a server's
/// (a test's) takes back the lock its own silent session holds, ending
/// that session by its backend alone, though Postgres names it `''`.
#[tokio::test]
async fn an_unnamed_pools_own_silent_session_is_taken_back_by_its_backend() {
    let db = TestDb::migrated().await;
    assert_eq!(db.store.application_name(), None);
    let mut old = ServerLock::take(&db.store).await.unwrap().unwrap();
    let stale = old.pid();
    let back = ServerLock::take_back(&db.store, stale)
        .await
        .unwrap()
        .expect("its own session's lock is taken back");
    assert_ne!(back.pid(), stale);
    assert_eq!(holder(&db.url).await, Some(back.pid()));
    assert!(old.held().await.is_err());
}

/// A relay in front of the database that holds new connections back while
/// it is held, and counts them; cut, it passes nothing more on the
/// connections it carries, as a network cut between the two would.
struct Relay {
    /// The database's URL through the relay.
    url: String,
    open: tokio::sync::watch::Sender<bool>,
    flowing: tokio::sync::watch::Sender<bool>,
    accepted: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    task: tokio::task::JoinHandle<()>,
}

impl Relay {
    /// A relay to the database of `url`, open.
    async fn start(url: &str) -> Self {
        let (user, rest) = url.split_once('@').unwrap();
        let (target, database) = rest.split_once('/').unwrap();
        let target = target.to_owned();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (open, gate) = tokio::sync::watch::channel(true);
        let (flowing, flow) = tokio::sync::watch::channel(true);
        let accepted = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = std::sync::Arc::clone(&accepted);
        let task = tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let mut gate = gate.clone();
                let flow = flow.clone();
                let target = target.clone();
                tokio::spawn(async move {
                    if gate.wait_for(|open| *open).await.is_err() {
                        return;
                    }
                    let Ok(server) = tokio::net::TcpStream::connect(&target).await else {
                        return;
                    };
                    let (from_client, to_client) = client.into_split();
                    let (from_server, to_server) = server.into_split();
                    tokio::join!(
                        pass(from_client, to_server, flow.clone()),
                        pass(from_server, to_client, flow),
                    );
                });
            }
        });
        Self {
            url: format!("{user}@127.0.0.1:{port}/{database}"),
            open,
            flowing,
            accepted,
            task,
        }
    }

    /// Holds new connections back, or lets them through.
    fn set_open(&self, open: bool) {
        self.open.send_replace(open);
    }

    /// Cuts the connections it carries, or lets them flow again.
    fn set_flowing(&self, flowing: bool) {
        self.flowing.send_replace(flowing);
    }

    /// How many connections it took.
    fn accepted(&self) -> usize {
        self.accepted.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// Passes what one side sends on to the other while the relay flows;
/// while it is cut, what was read is held, as a cut network holds it.
async fn pass(
    mut from: tokio::net::tcp::OwnedReadHalf,
    mut to: tokio::net::tcp::OwnedWriteHalf,
    mut flow: tokio::sync::watch::Receiver<bool>,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut buffer = vec![0; 16 * 1024];
    loop {
        let read = match from.read(&mut buffer).await {
            Ok(0) | Err(_) => return,
            Ok(read) => read,
        };
        if flow.wait_for(|flowing| *flowing).await.is_err()
            || to.write_all(&buffer[..read]).await.is_err()
        {
            return;
        }
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Third check of #98: a connect the pool began before the fence and that
/// opens after it carries no statement, and the pool does not try again:
/// the connection waited for fails at once, not at the acquire timeout,
/// and no new session is opened in the database after the fence.
#[tokio::test]
async fn a_connect_under_way_at_the_fence_fails_at_once_and_is_not_tried_again() {
    let db = TestDb::migrated().await;
    let relay = Relay::start(&db.url).await;
    let store = server_store(&relay.url, 2).await;
    // The pool's one open connection is busy: the next acquire connects.
    let busy = store.pool().acquire().await.unwrap();
    relay.set_open(false);
    let before = relay.accepted();
    let waiting = {
        let store = store.clone();
        tokio::spawn(async move { store.pool().acquire().await.map(drop) })
    };
    for _ in 0..40 {
        if relay.accepted() > before {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(relay.accepted(), before + 1, "the acquire connects");

    store.fence();
    let let_through = Instant::now();
    relay.set_open(true);
    assert!(waiting.await.unwrap().is_err());
    assert!(
        let_through.elapsed() < Duration::from_secs(2),
        "{:?}",
        let_through.elapsed()
    );
    // Nothing was tried again through the relay.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(relay.accepted(), before + 1);
    drop(busy);
}

/// F267: a server that stopped for its lock gave what ran 8 s to end, and
/// always used all of it. Into a cut network, a call that took an idle
/// connection tests it first (sqlx's ping), and that test heard nothing of
/// the fence: it waited out the whole acquire timeout
/// (`database.connect_timeout`, 10 s). It fails at the fence now, with no
/// connect tried.
#[tokio::test]
async fn a_call_that_tests_an_idle_connection_into_a_cut_network_ends_at_the_fence() {
    let db = TestDb::migrated().await;
    let relay = Relay::start(&db.url).await;
    let store = server_store(&relay.url, 2).await;
    // One idle connection, and a call of the server's that is lent it.
    drop(store.pool().acquire().await.unwrap());
    store.proxies().insert(&proxy("before")).await.unwrap();
    let opened = relay.accepted();
    relay.set_flowing(false);
    let waiting = {
        let store = store.clone();
        tokio::spawn(async move { store.proxies().insert(&proxy("cut")).await })
    };
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!waiting.is_finished(), "its test is under way");

    let fenced = Instant::now();
    store.fence();
    let ended = tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("the call ends at the fence, not at the acquire timeout");
    assert!(ended.unwrap().is_err());
    assert!(
        fenced.elapsed() < Duration::from_secs(1),
        "{:?}",
        fenced.elapsed()
    );
    // It connected to nothing on its way out.
    assert_eq!(relay.accepted(), opened);
    relay.set_flowing(true);
    assert_eq!(proxies(&db.url).await, 1);
}

/// F267: an idle connection is still tested before it is lent: one that
/// the database ended is not given to a call, which gets a new one.
#[tokio::test]
async fn an_idle_connection_the_database_ended_is_not_lent() {
    let db = TestDb::migrated().await;
    let store = server_store(&db.url, 1).await;
    let name = store.application_name().unwrap();
    store.proxies().insert(&proxy("first")).await.unwrap();
    // The database ends the pool's idle session behind its back.
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(&db.url)
        .await
        .unwrap();
    let ended: i64 = sqlx::query_scalar(
        "SELECT count(*) FILTER (WHERE pg_terminate_backend(pid)) FROM pg_stat_activity \
         WHERE application_name = $1",
    )
    .bind(&name)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(ended, 1);
    pool.close().await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    store.proxies().insert(&proxy("second")).await.unwrap();
    assert_eq!(proxies(&db.url).await, 2);
}
