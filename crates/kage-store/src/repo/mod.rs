//! One repository per group of tables. Each borrows the pool from
//! [`Store`](crate::Store) and maps rows to the domain types of `kage-core`.

use sqlx::{PgConnection, PgPool, Postgres, Transaction};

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
mod share;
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
pub(crate) use share::{Places, Write, begin_booking, begin_record, begin_renewal};
pub use webhooks::{AttemptEnd, WebhookRepo};

/// Begins a transaction for work whose size nothing bounds: what a sweep
/// deletes with a job, the items of a job that ends. Its statements may run
/// longer than the store lets others (F365), or a sweep that is cut once
/// would be cut every time; only each wait for a lock keeps that limit.
pub(crate) async fn begin_unbounded(
    pool: &PgPool,
) -> Result<Transaction<'static, Postgres>, StoreError> {
    let mut transaction = pool.begin().await?;
    unbounded(&mut transaction).await?;
    Ok(transaction)
}

/// As [`begin_unbounded`], for such work while pages a site was asked for
/// are under way: it waits for a lock as [`begin_record`]'s do.
pub(crate) async fn begin_unbounded_record(places: &Places) -> Result<Write, StoreError> {
    let mut write = begin_record(places).await?;
    unbounded(&mut write).await?;
    Ok(write)
}

/// Lifts the limit of a transaction's statements, but not of their waits for
/// a lock.
async fn unbounded(connection: &mut PgConnection) -> Result<(), StoreError> {
    // The first statement reads the limit the second one lifts.
    sqlx::query("SELECT set_config('lock_timeout', current_setting('statement_timeout'), true)")
        .execute(&mut *connection)
        .await?;
    sqlx::query("SET LOCAL statement_timeout = 0")
        .execute(&mut *connection)
        .await?;
    Ok(())
}

/// Declares a repository: a named borrow of the pool and its places.
macro_rules! repository {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy)]
        pub struct $name<'a> {
            pool: &'a ::sqlx::PgPool,
            // Not every repository writes what follows a site's answer.
            #[allow(dead_code)]
            places: &'a $crate::repo::Places,
        }

        impl<'a> $name<'a> {
            pub(crate) const fn new(store: &'a $crate::Store) -> Self {
                Self {
                    pool: store.pool(),
                    places: store.places(),
                }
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
