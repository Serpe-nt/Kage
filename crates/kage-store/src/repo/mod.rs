//! One repository per group of tables. Each borrows the pool from
//! [`Store`](crate::Store) and maps rows to the domain types of `kage-core`.

use sqlx::{PgPool, Postgres, Transaction};

use crate::StoreError;

mod access;
mod artifacts;
mod assets;
mod bandwidth;
mod caches;
mod cookies;
mod events;
mod fetch;
mod jobs;
mod personas;
mod proxies;
mod webhooks;

pub use access::{ApiKeyRepo, AuditRepo, HeldPersona, Inserted, OpenSessions, SessionRepo};
pub use artifacts::ArtifactRepo;
pub use assets::{
    HttpAsset, HttpAssetRepo, MAX_ASSET_BYTES, MAX_ASSET_POLICY_BYTES, MAX_ASSET_URL_BYTES,
    MAX_ASSET_VALIDATOR_BYTES, MAX_ASSET_VARIED_BYTES, MAX_ASSETS,
};
pub use bandwidth::{BandwidthRepo, Traffic};
pub use caches::{
    KeptFrom, ResponseCacheEntry, ResponseCacheRepo, RobotsCacheEntry, RobotsCacheRepo,
    SiteExitRepo, SiteScoutRepo,
};
pub use cookies::{Cleared, HttpCookieRepo, JarCookie};
pub use events::{BreakerRepo, HealthEventRepo, SelftestRepo};
pub use fetch::{AttemptRepo, RequestRepo, ResultRepo};
pub use jobs::{
    Created, Deleted, FrontierRepo, JobCount, JobCursor, JobItemRepo, JobRepo, Lease, NoJobCursor,
    OpenCrawl, OpenOfKey, ReadItem, Tally,
};
pub use personas::{BrowserUpgrade, PersonaDomainStateRepo, PersonaRepo, Upgraded};
pub use proxies::ProxyRepo;
pub use webhooks::{AttemptEnd, WebhookRepo};

/// Begins a transaction for work whose size nothing bounds: what a sweep
/// deletes with a job, the items of a job that ends. Its statements may run
/// longer than the store lets others (F365), or a sweep that is cut once
/// would be cut every time; only each wait for a lock keeps that limit.
pub(crate) async fn begin_unbounded(
    pool: &PgPool,
) -> Result<Transaction<'static, Postgres>, StoreError> {
    unbounded(pool.begin().await?).await
}

/// As [`begin_unbounded`], for such work while pages a site was asked for
/// are under way: it waits for a lock as [`begin_after_ask`]'s do.
pub(crate) async fn begin_unbounded_after_ask(
    pool: &PgPool,
) -> Result<Transaction<'static, Postgres>, StoreError> {
    unbounded(begin_after_ask(pool).await?).await
}

/// Lifts the limit of a transaction's statements, but not of their waits for
/// a lock.
async fn unbounded(
    mut transaction: Transaction<'static, Postgres>,
) -> Result<Transaction<'static, Postgres>, StoreError> {
    // The first statement reads the limit the second one lifts.
    sqlx::query("SELECT set_config('lock_timeout', current_setting('statement_timeout'), true)")
        .execute(&mut *transaction)
        .await?;
    sqlx::query("SET LOCAL statement_timeout = 0")
        .execute(&mut *transaction)
        .await?;
    Ok(transaction)
}

/// The longest a statement of a write that follows a site's answer may run,
/// its wait for a lock included.
const AFTER_ASK: &str = "10min";

/// Begins a transaction for a write that follows what a site was asked: an
/// attempt and what it says of the site, a result and what it keeps, and
/// every write under a job's lease, whose failure drops the job's pages under
/// way. What such a write says is nowhere else, and the page would be asked
/// for again: it waits out a lock that others are cut at (F365), though not
/// one without an end. An operator's longer limit stands.
pub(crate) async fn begin_after_ask(
    pool: &PgPool,
) -> Result<Transaction<'static, Postgres>, StoreError> {
    let mut transaction = pool.begin().await?;
    sqlx::query(
        "SELECT set_config('statement_timeout',
                           CASE WHEN own = interval '0' OR own > $1::text::interval
                                THEN current_setting('statement_timeout') ELSE $1 END,
                           true)
         FROM (SELECT current_setting('statement_timeout')::interval AS own) AS limits",
    )
    .bind(AFTER_ASK)
    .execute(&mut *transaction)
    .await?;
    Ok(transaction)
}

/// Declares a repository: a named borrow of the pool.
macro_rules! repository {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy)]
        pub struct $name<'a> {
            pool: &'a ::sqlx::PgPool,
        }

        impl<'a> $name<'a> {
            pub(crate) const fn new(pool: &'a ::sqlx::PgPool) -> Self {
                Self { pool }
            }
        }
    };
}

pub(crate) use repository;

/// Largest page a listing returns, whatever the caller asks for.
pub(crate) const MAX_PAGE: u32 = 1000;

/// Clamps a caller's page size to `1..=MAX_PAGE` as the `bigint` that
/// `LIMIT` takes.
pub(crate) fn page_limit(limit: u32) -> i64 {
    i64::from(limit.clamp(1, MAX_PAGE))
}

#[cfg(test)]
mod tests {
    use super::{MAX_PAGE, page_limit};

    #[test]
    fn page_sizes_are_clamped() {
        assert_eq!(page_limit(0), 1);
        assert_eq!(page_limit(50), 50);
        assert_eq!(page_limit(u32::MAX), i64::from(MAX_PAGE));
    }
}
