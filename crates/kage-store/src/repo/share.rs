//! The share of the pool that writes after a site's answer may take (F408).
//!
//! Such a write waits out a lock on its table for minutes ([`begin_record`],
//! [`begin_booking`]), and there are as many of them at once as there are
//! pages: behind one locked table they held every connection of the pool, and
//! whoever then found none failed, such writes too, whose pages were asked
//! for again. So each takes a place before it takes a connection, and those
//! that nobody waits for leave some places to the others.

use std::ops::{Deref, DerefMut};
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use scopeguard::ScopeGuard;
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use tokio::runtime::Handle;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::StoreError;

/// The longest a statement of a write that follows a site's answer may run,
/// its wait for a lock included.
const AFTER_ASK: &str = "10min";

/// How long a write waits for a place before the operator is told.
const TELL_AFTER: Duration = Duration::from_secs(5);

/// How many of a pool's connections the writes after a site's answer may
/// hold at once: seven of ten, and never the last two, but always one.
fn share(connections: u32) -> usize {
    let most = (connections.saturating_mul(7) / 10).min(connections.saturating_sub(2));
    usize::try_from(most.max(1)).unwrap_or(1)
}

/// How many of the places in a share the records may hold at once: four of
/// seven, but always one.
fn records(share: usize) -> usize {
    (share * 4 / 7).max(1)
}

/// The places of one pool. Everything that writes over the pool shares them:
/// clones of the store, and the artifact store.
#[derive(Debug, Clone)]
pub(crate) struct Places {
    pool: PgPool,
    after_ask: Arc<Semaphore>,
    records: Arc<Semaphore>,
    renewals: Arc<Semaphore>,
    line: Arc<Line>,
}

impl Places {
    /// The places of `pool`, by the connections it may have.
    pub(crate) fn of(pool: &PgPool) -> Self {
        let share = share(pool.options().get_max_connections());
        Self {
            pool: pool.clone(),
            after_ask: Arc::new(Semaphore::new(share)),
            records: Arc::new(Semaphore::new(records(share))),
            renewals: Arc::new(Semaphore::new(1)),
            line: Arc::default(),
        }
    }

    /// Waits for a permit of each of `lines`, one after the other, for as long
    /// as it takes, or until the pool is closed (a store that is fenced, F267).
    /// The records' line comes before the one of all: who has a permit of the
    /// last waits for no other.
    async fn take(&self, lines: &[&Arc<Semaphore>]) -> Result<Place, StoreError> {
        let mut permits = Vec::with_capacity(lines.len());
        for line in lines {
            let free = Arc::clone(line).acquire_owned();
            let permit = self.pool.close_event().do_until(free).await?;
            permits.push(permit.map_err(|_| sqlx::Error::PoolClosed)?);
        }
        Ok(Place {
            pool: self.pool.clone(),
            _permits: permits,
        })
    }

    /// A connection for a write that has its place. What needs none (a new
    /// request's row, a new job) may hold the rest of the pool behind another
    /// lock, each for as long as an ordinary statement may run: this waits for
    /// a turn among them, at the end of the pool's line again each time it was
    /// not served, so at worst until the lock is gone. Where the pool is not
    /// full it is the database that cannot be reached, and the write fails.
    async fn connection(&self) -> Result<Transaction<'static, Postgres>, StoreError> {
        loop {
            match self.pool.begin().await {
                Err(sqlx::Error::PoolTimedOut)
                    if self.pool.size() >= self.pool.options().get_max_connections() => {}
                begun => return Ok(begun?),
            }
        }
    }
}

/// The writes after a site's answer that wait for a place. A stretch in which
/// some always do is logged once as it grows long and once as it ends.
#[derive(Debug, Default)]
struct Line(Mutex<Stretch>);

#[derive(Debug, Default)]
struct Stretch {
    waiting: usize,
    told: bool,
    longest: Duration,
}

impl Line {
    fn join(&self) -> Waiter<'_> {
        self.stretch().waiting += 1;
        Waiter {
            line: self,
            since: Instant::now(),
        }
    }

    fn stretch(&self) -> MutexGuard<'_, Stretch> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One of them, until this is dropped.
struct Waiter<'a> {
    line: &'a Line,
    since: Instant,
}

impl Waiter<'_> {
    fn tell(&self) {
        let mut stretch = self.line.stretch();
        if !std::mem::replace(&mut stretch.told, true) {
            tracing::warn!(
                waiting = stretch.waiting,
                oldest_ms = millis(self.since.elapsed()),
                "what sites answered waits to be written: such writes hold all the database connections they may"
            );
        }
    }
}

impl Drop for Waiter<'_> {
    fn drop(&mut self) {
        let mut stretch = self.line.stretch();
        stretch.waiting -= 1;
        stretch.longest = stretch.longest.max(self.since.elapsed());
        if stretch.waiting == 0 {
            let over = std::mem::take(&mut *stretch);
            if over.told {
                tracing::info!(
                    longest_ms = millis(over.longest),
                    "no write of what a site answered waits for a connection any more"
                );
            }
        }
    }
}

fn millis(time: Duration) -> u64 {
    u64::try_from(time.as_millis()).unwrap_or(u64::MAX)
}

/// A place, taken until this is dropped.
struct Place {
    pool: PgPool,
    _permits: Vec<OwnedSemaphorePermit>,
}

type Held = (Transaction<'static, Postgres>, Option<Place>);

/// A transaction and its place among the writes of its kind. One that is
/// dropped before its end is rolled back, and keeps its place until the
/// database is done with it: a statement whose caller went away holds the
/// connection until Postgres ends it. Only one given up in its commit lets
/// the place go before the answer to that.
///
/// Nothing may begin another while it holds one: with every place taken so,
/// each would wait for the others.
pub(crate) struct Write(ScopeGuard<Held, fn(Held)>);

impl Write {
    /// A transaction that needs no place.
    pub(crate) fn placeless(transaction: Transaction<'static, Postgres>) -> Self {
        Self::holding(transaction, None)
    }

    fn holding(transaction: Transaction<'static, Postgres>, place: Option<Place>) -> Self {
        Self(scopeguard::guard((transaction, place), give_up))
    }

    pub(crate) async fn commit(self) -> Result<(), StoreError> {
        let (transaction, _place) = ScopeGuard::into_inner(self.0);
        Ok(transaction.commit().await?)
    }

    pub(crate) async fn rollback(self) -> Result<(), StoreError> {
        let (transaction, _place) = ScopeGuard::into_inner(self.0);
        Ok(transaction.rollback().await?)
    }
}

impl Deref for Write {
    type Target = PgConnection;

    fn deref(&self) -> &PgConnection {
        &self.0.0
    }
}

impl DerefMut for Write {
    fn deref_mut(&mut self) -> &mut PgConnection {
        &mut self.0.0
    }
}

/// Rolls back a transaction nobody waits for, and only then lets its place
/// go. A pool that is closed meanwhile closes the connection itself.
fn give_up((transaction, place): Held) {
    let (Some(place), Ok(runtime)) = (place, Handle::try_current()) else {
        return;
    };
    runtime.spawn(async move {
        let mut closed = place.pool.close_event();
        let _ = closed.do_until(transaction.rollback()).await;
        drop(place);
    });
}

/// Begins a write that records what a site was asked and answered: an attempt,
/// a result and what it keeps, and every write under a job's lease, whose
/// failure gives the job back. What such a write says is nowhere else, and a
/// page would be asked for again: it waits out a lock that others are cut at
/// (F365), though not one without an end. An operator's longer limit stands.
///
/// It takes a place first, one of the records', and waits for it as long as it
/// takes; the limit of its statements begins after that.
pub(crate) async fn begin_record(places: &Places) -> Result<Write, StoreError> {
    begin_after_ask(places, &[&places.records, &places.after_ask]).await
}

/// As [`begin_record`], for a write that others wait for meanwhile: what an
/// attempt says of its persona and its site, whose persona is held until then,
/// a site's scout and `robots.txt`, whose choice and request are held (though
/// the attempt that asked for the file is a record like any), and the
/// job a fetch is carried on as, whose caller waits for its answer. Any place
/// will do, so that a lock on a table of the records leaves some.
pub(crate) async fn begin_booking(places: &Places) -> Result<Write, StoreError> {
    begin_after_ask(places, &[&places.after_ask]).await
}

async fn begin_after_ask(places: &Places, lines: &[&Arc<Semaphore>]) -> Result<Write, StoreError> {
    let place = {
        let waiter = places.line.join();
        let mut place = pin!(places.take(lines));
        tokio::select! {
            biased;
            place = &mut place => place?,
            () = tokio::time::sleep(TELL_AFTER) => {
                waiter.tell();
                place.await?
            }
        }
    };
    let mut write = Write::holding(places.connection().await?, Some(place));
    sqlx::query(
        "SELECT set_config('statement_timeout',
                           CASE WHEN own = interval '0' OR own > $1::text::interval
                                THEN current_setting('statement_timeout') ELSE $1 END,
                           true)
         FROM (SELECT current_setting('statement_timeout')::interval AS own) AS limits",
    )
    .bind(AFTER_ASK)
    .execute(&mut *write)
    .await?;
    Ok(write)
}

/// Begins the renewal of a job's lease. The job's own writes hold its row
/// while they wait for a table, and with every job of the server in that
/// state the renewals took the rest of the pool. So they go one at a time, by
/// a place of their own, and wait for a lock no longer than `patience`, or
/// than the operator's own limit: one that was cut is made again, and until
/// then the server claims no job it works (F407).
pub(crate) async fn begin_renewal(
    places: &Places,
    patience: Duration,
) -> Result<Write, StoreError> {
    let place = places.take(&[&places.renewals]).await?;
    let mut write = Write::holding(places.pool.begin().await?, Some(place));
    sqlx::query(
        "SELECT set_config('lock_timeout', $1, true)
         WHERE current_setting('lock_timeout')::interval = interval '0'
            OR current_setting('lock_timeout')::interval > $1::text::interval",
    )
    // Postgres reads 0 as no limit at all.
    .bind(format!("{}ms", millis(patience).max(1)))
    .execute(&mut *write)
    .await?;
    Ok(write)
}

#[cfg(test)]
mod tests {
    use super::{records, share};

    #[test]
    fn two_connections_are_left_where_there_are_three() {
        let shares = [1, 2, 3, 4, 5, 6, 8, 10, 20, 1000].map(share);
        assert_eq!(shares, [1, 1, 1, 2, 3, 4, 5, 7, 14, 700]);
        assert_eq!(shares.map(records), [1, 1, 1, 1, 1, 2, 2, 4, 8, 400]);
        for connections in 3..=1000 {
            assert!(share(connections) + 2 <= connections as usize);
        }
    }
}
