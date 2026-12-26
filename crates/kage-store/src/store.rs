//! The connection pool, the migrations and the repositories.

use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use kage_core::config::DatabaseConfig;
use sqlx::migrate::Migrator;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection, PgConnection, PgPool};
use tokio::sync::watch;

use crate::StoreError;
use crate::repo::{
    ApiKeyRepo, ArtifactRepo, AttemptRepo, AuditRepo, BandwidthRepo, BreakerRepo, FrontierRepo,
    HealthEventRepo, HttpAssetRepo, HttpCookieRepo, JobItemRepo, JobRepo, PersonaDomainStateRepo,
    PersonaRepo, Places, ProxyRepo, RequestRepo, ResponseCacheRepo, ResultRepo, SelftestRepo,
    SessionRepo, SiteExitRepo, SiteScoutRepo, WebhookRepo,
};

/// The migrations in `crates/kage-store/migrations`, embedded at compile time.
static MIGRATOR: Migrator = sqlx::migrate!("./migrations");

/// One migration and whether the database has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationState {
    /// The migration's version number.
    pub version: i64,
    /// Its description, from the file name.
    pub description: String,
    /// Whether it has been applied.
    pub applied: bool,
    /// Whether the applied copy is the one this binary carries. `None` when
    /// it has not been applied.
    pub checksum_matches: Option<bool>,
}

/// The state of every migration this binary carries, plus any the database
/// has that this binary does not know.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationStatus {
    /// One entry per known migration, in version order.
    pub migrations: Vec<MigrationState>,
    /// Versions applied to the database that this binary does not carry: the
    /// database is ahead of the binary.
    pub unknown_versions: Vec<i64>,
    /// Tables that a migration which has not been applied creates, and that
    /// the database has all the same: Kage's own without the record of
    /// their migrations, or another program's (F588).
    pub in_the_way: Vec<String>,
}

impl MigrationStatus {
    /// Known migrations that have not been applied.
    pub fn pending(&self) -> Vec<i64> {
        self.migrations
            .iter()
            .filter(|migration| !migration.applied)
            .map(|migration| migration.version)
            .collect()
    }

    /// Applied migrations whose content differs from this binary's copy.
    pub fn modified(&self) -> Vec<i64> {
        self.migrations
            .iter()
            .filter(|migration| migration.checksum_matches == Some(false))
            .map(|migration| migration.version)
            .collect()
    }

    /// Whether the database is of a release before 3.0.0, which this one does
    /// not take over: it has a migration older than the first there is now.
    pub fn is_of_an_older_release(&self) -> bool {
        self.migrations.first().is_some_and(|first| {
            self.unknown_versions
                .iter()
                .any(|version| *version < first.version)
        })
    }

    /// Why this database is not one the migrations can be applied to, if it
    /// is not: it is of a release before 3.0.0, or has tables of theirs
    /// without their record. Kage starts with an empty one then.
    pub fn refusal(&self) -> Option<StoreError> {
        if self.is_of_an_older_release() {
            Some(StoreError::OlderRelease)
        } else if self.in_the_way.is_empty() {
            None
        } else {
            Some(StoreError::TablesInTheWay(self.in_the_way.clone()))
        }
    }

    /// Whether the schema is exactly what this binary expects.
    pub fn is_clean(&self) -> bool {
        self.pending().is_empty() && self.modified().is_empty() && self.unknown_versions.is_empty()
    }
}

/// Access to Postgres: the pool, the migrations and one repository per
/// group of tables.
///
/// A server that may no longer hold its database's lock fences its store
/// ([`Store::fence`]): from that instant no new statement of its leaves for
/// the database; what was under way on a connection in use is ended with
/// the store's sessions ([`Store::end_own_sessions`]; QA round four
/// lock-01, review of #98).
#[derive(Clone)]
pub struct Store {
    pool: PgPool,
    /// What the writes after a site's answer may take of it (F408).
    places: Places,
    fenced: Arc<AtomicBool>,
    /// Tells what waits on a connection that the store is fenced, once the
    /// pool is closed ([`Store::fence`], F267).
    fence_heard: Arc<watch::Sender<bool>>,
    /// How the store's sessions connect, kept apart from the pool's: the
    /// fence points the pool elsewhere, and the store still ends its own
    /// sessions with these (review of #98).
    options: Arc<PgConnectOptions>,
}

/// What a store shows of itself: its pool and whether it is fenced, never
/// its connect options, which hold the database's password (review of
/// #98: a derived `Debug` printed them).
impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store")
            .field("pool", &self.pool)
            .field("fenced", &self.fenced.load(Ordering::SeqCst))
            .finish_non_exhaustive()
    }
}

/// Where a fenced pool would connect: a socket that is never there, so
/// that a connect asked for after the fence fails at once and for good,
/// with no session opened and no retry (sqlx retries a refused connect,
/// and one its `after_connect` refused, until the acquire timeout; review
/// of #98).
const FENCED_SOCKET: &str = "/nonexistent/kage-store-fenced";

/// The prefix of the `application_name` of a server's sessions; the rest is
/// the server's own id, so that it can find its own sessions and end them
/// ([`Store::end_own_sessions`]).
pub const APPLICATION_NAME_PREFIX: &str = "kage ";

/// The longest a statement of the store's may run, the wait for a lock
/// included; Postgres ends it then (`statement_timeout`, F365). A call that
/// was given up keeps its connection until its statement ends, so a locked
/// table took every connection of the pool. The slowest statement whose rows
/// something bounds took 0.2 s (a job's 100,000 open items). What nothing
/// bounds runs under [`begin_unbounded`](crate::repo::begin_unbounded), what
/// follows a site's answer waits longer
/// ([`begin_record`](crate::repo::begin_record)), and a migration has no limit
/// ([`Store::migrate`]).
const STATEMENT_TIMEOUT: &str = "30s";

/// The setting of Postgres's that ends a statement.
const STATEMENT_TIMEOUT_SETTING: &str = "statement_timeout";

/// `options` with [`STATEMENT_TIMEOUT`], unless the operator's URL sets a
/// limit of its own (`options[statement_timeout]`, or any other spelling
/// Postgres takes: `--statement-timeout`, and no case).
fn limited(options: PgConnectOptions) -> PgConnectOptions {
    if options
        .get_options()
        .map(|set| set.to_ascii_lowercase().replace('-', "_"))
        .is_some_and(|set| set.contains(STATEMENT_TIMEOUT_SETTING))
    {
        options
    } else {
        options.options([(STATEMENT_TIMEOUT_SETTING, STATEMENT_TIMEOUT)])
    }
}

/// What the pool's hook says of a connection it just opened: refused once
/// the store is fenced, so that a connect under way at the fence carries
/// no statement after it (review of #98).
fn refuse_when_fenced(fenced: &AtomicBool) -> Result<(), sqlx::Error> {
    if fenced.load(Ordering::SeqCst) {
        Err(sqlx::Error::PoolClosed)
    } else {
        Ok(())
    }
}

/// Tests an idle connection before the pool lends it, as sqlx's own
/// `test_before_acquire` does, and gives the test up as soon as the store
/// is fenced, or at once if it was: the connection is closed, and the
/// acquire fails with `PoolClosed` (F267).
async fn ping_unless_fenced(
    connection: &mut PgConnection,
    mut fence: watch::Receiver<bool>,
) -> Result<bool, sqlx::Error> {
    if *fence.borrow_and_update() {
        return Err(sqlx::Error::PoolClosed);
    }
    tokio::select! {
        pinged = connection.ping() => pinged.map(|()| true),
        _ = fence.wait_for(|fenced| *fenced) => Err(sqlx::Error::PoolClosed),
    }
}

impl Store {
    /// Connects with the configured pool size and timeout.
    ///
    /// Every session of the store, and the server lock's, is named
    /// `kage <id>` with an id of this store's own (`application_name`),
    /// whatever the URL names, and keeps the lock's short TCP keepalives
    /// and its TCP user timeout ([`crate::KEEPALIVES`]): Postgres ends a
    /// session whose server vanished without closing it about a minute
    /// after its last answer, whether the session was idle or had an
    /// answer under way, and nothing that server had sent on it runs later
    /// (review of #98). A connection that is opened once the store is
    /// fenced is refused before any statement goes on it.
    ///
    /// Postgres ends a statement that runs longer than 30 s, or than
    /// `options[statement_timeout]` in the URL says (F365): the call fails
    /// as one the database could not run now
    /// ([`StoreError::is_connection`]), and its connection is free again.
    ///
    /// # Errors
    ///
    /// Fails when the database cannot be reached.
    pub async fn connect(config: &DatabaseConfig) -> Result<Self, StoreError> {
        let options = PgConnectOptions::from_str(config.url.expose())?
            .application_name(&format!(
                "{APPLICATION_NAME_PREFIX}{}",
                uuid::Uuid::now_v7().simple()
            ))
            .options([
                ("tcp_keepalives_idle", "30"),
                ("tcp_keepalives_interval", "10"),
                ("tcp_keepalives_count", "3"),
                ("tcp_user_timeout", "60000"),
            ]);
        let options = limited(options);
        let fenced = Arc::new(AtomicBool::new(false));
        let hook = Arc::clone(&fenced);
        let fence_heard = Arc::new(watch::channel(false).0);
        let heard = Arc::clone(&fence_heard);
        let pool = PgPoolOptions::new()
            .max_connections(config.max_connections)
            .acquire_timeout(config.connect_timeout.get())
            // A connection the pool began to open before the fence came
            // carries no statement once it is open (review of #98).
            .after_connect(move |_, _| {
                let opened = refuse_when_fenced(&hook);
                Box::pin(async move { opened })
            })
            // An idle connection is tested before it is lent, as sqlx
            // does by itself, but the test gives up at the fence: sqlx's
            // own ping hears nothing of the pool's close, and into a cut
            // network it waited out the whole acquire timeout
            // (`database.connect_timeout`, 10 s), longer than the stop
            // for the lock gives what runs to end (F267).
            .test_before_acquire(false)
            .before_acquire(move |connection, _| {
                Box::pin(ping_unless_fenced(connection, heard.subscribe()))
            })
            .connect_with(options)
            .await?;
        let options = pool.connect_options();
        Ok(Self {
            places: Places::of(&pool),
            pool,
            fenced,
            fence_heard,
            options,
        })
    }

    /// Wraps an existing pool. Clones of the store share what the pool may
    /// be used for at once; another store over the same pool counts for
    /// itself.
    pub fn from_pool(pool: PgPool) -> Self {
        let options = pool.connect_options();
        Self {
            places: Places::of(&pool),
            pool,
            fenced: Arc::new(AtomicBool::new(false)),
            fence_heard: Arc::new(watch::channel(false).0),
            options,
        }
    }

    /// The underlying pool.
    pub const fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// The places of the writes that follow a site's answer.
    pub(crate) const fn places(&self) -> &Places {
        &self.places
    }

    /// Closes every connection. Queries after this fail.
    pub async fn close(&self) {
        self.pool.close().await;
    }

    /// Fences the store at once: from this call on, no statement of this
    /// store's leaves for the database. The pool is closed: what waits for
    /// a connection and what asks for one later is refused at once
    /// (`PoolClosed`), and a connection given back is closed, not used
    /// again. Every clone of the store is fenced with it, and so is
    /// whatever shares its pool (the artifact store). A statement already
    /// on its way when the store is fenced is not called back: see
    /// [`Store::end_own_sessions`].
    ///
    /// A server fences its store when it may no longer hold its database's
    /// lock (ADR 0005; QA round four lock-01): another server may take the
    /// lock soon, and the jobs this one held are claimed again once their
    /// leases run out.
    pub fn fence(&self) {
        if !self.fenced.swap(true, Ordering::SeqCst) {
            // The pool is marked closed by the call itself; the future
            // only waits for the connections in use to come back, which a
            // cut network may hold up for long.
            let closing = self.pool.close();
            drop(closing);
            // A connect the pool began before the fence is refused by
            // its hook once open, and the pool's next try fails at once:
            // it reads these options, and nothing answers there.
            self.pool
                .set_connect_options((*self.options).clone().socket(FENCED_SOCKET));
            // Last, once the pool is closed and points nowhere: an idle
            // connection's test under way gives up, and the acquire it
            // served fails at once, with no connect tried (F267).
            self.fence_heard.send_replace(true);
        }
    }

    /// Whether the store was fenced ([`Store::fence`]).
    pub fn fenced(&self) -> bool {
        self.fenced.load(Ordering::SeqCst)
    }

    /// How the store's sessions connect: its own options, never the
    /// pool's, which the fence points elsewhere ([`Store::fence`]; QA
    /// round four F258).
    pub(crate) fn connect_options(&self) -> &PgConnectOptions {
        &self.options
    }

    /// The `application_name` this store's sessions carry, when it named
    /// them ([`Store::connect`]).
    pub fn application_name(&self) -> Option<String> {
        self.options
            .get_application_name()
            .filter(|name| name.starts_with(APPLICATION_NAME_PREFIX))
            .map(str::to_owned)
    }

    /// Ends every session of this store's in the database, the server
    /// lock's among them, over a connection of its own that is closed
    /// afterwards; within `within`. A fenced server does this on its way
    /// out: a session its process can no longer close (a network that was
    /// cut while it dropped the connection) would otherwise hold the lock,
    /// and whatever was sent on it, until Postgres gives it up about a
    /// minute later (QA round four lock-02). Returns how many sessions
    /// were ended.
    ///
    /// # Errors
    ///
    /// Fails when the store's sessions carry no name of its own, or the
    /// database cannot be reached within `within`.
    pub async fn end_own_sessions(&self, within: Duration) -> Result<u64, StoreError> {
        let Some(name) = self.application_name() else {
            return Err(StoreError::Unnamed);
        };
        let options = (*self.options).clone();
        let ending = async move {
            let mut connection = PgConnection::connect_with(&options).await?;
            let ended: i64 = sqlx::query_scalar(
                "SELECT count(*) FILTER (WHERE pg_terminate_backend(pid)) FROM pg_stat_activity \
                 WHERE application_name = $1 AND datname = current_database() \
                 AND pid <> pg_backend_pid()",
            )
            .bind(&name)
            .fetch_one(&mut connection)
            .await?;
            // They are ended: a close the database does not answer
            // changes nothing of that.
            let _ = connection.close().await;
            Ok::<_, StoreError>(u64::try_from(ended).unwrap_or(0))
        };
        tokio::time::timeout(within, ending)
            .await
            .map_err(|_| StoreError::Unreachable(within))?
    }

    /// Applies every migration that has not been applied yet. Running it
    /// again changes nothing. A migration may run as long as it needs, and
    /// wait as long for another's (F365): it has a connection without the
    /// store's limit, which is closed afterwards and serves nothing else.
    ///
    /// # Errors
    ///
    /// Fails when a migration cannot be applied or an applied migration was
    /// modified afterwards. Nothing is changed in a database of a release
    /// before 3.0.0 ([`StoreError::OlderRelease`]), nor in one that has
    /// tables of the migrations without their record
    /// ([`StoreError::TablesInTheWay`]).
    pub async fn migrate(&self) -> Result<(), StoreError> {
        if self.pool.is_closed() {
            return Err(StoreError::Database(sqlx::Error::PoolClosed));
        }
        // Of two settings of one name Postgres takes the last.
        let options = (*self.options)
            .clone()
            .options([(STATEMENT_TIMEOUT_SETTING, "0")]);
        let unlimited = PgPoolOptions::new()
            .max_connections(1)
            .acquire_timeout(self.pool.options().get_acquire_timeout())
            .connect_with(options)
            .await?;
        let applied = apply(&unlimited).await;
        unlimited.close().await;
        applied
    }

    /// Compares the database with the migrations this binary carries.
    ///
    /// # Errors
    ///
    /// Fails when the database cannot be queried.
    pub async fn migration_status(&self) -> Result<MigrationStatus, StoreError> {
        status_of(&self.pool).await
    }

    /// Proxies.
    pub const fn proxies(&self) -> ProxyRepo<'_> {
        ProxyRepo::new(self)
    }

    /// Cookie jars of the http path.
    pub const fn http_cookies(&self) -> HttpCookieRepo<'_> {
        HttpCookieRepo::new(self)
    }

    /// What the http path remembers of the assets each persona fetched.
    pub const fn http_assets(&self) -> HttpAssetRepo<'_> {
        HttpAssetRepo::new(self)
    }

    /// Personas.
    pub const fn personas(&self) -> PersonaRepo<'_> {
        PersonaRepo::new(self)
    }

    /// Per-domain persona state.
    pub const fn persona_domain_state(&self) -> PersonaDomainStateRepo<'_> {
        PersonaDomainStateRepo::new(self)
    }

    /// API keys.
    pub const fn api_keys(&self) -> ApiKeyRepo<'_> {
        ApiKeyRepo::new(self)
    }

    /// Sessions.
    pub const fn sessions(&self) -> SessionRepo<'_> {
        SessionRepo::new(self)
    }

    /// Requests.
    pub const fn requests(&self) -> RequestRepo<'_> {
        RequestRepo::new(self)
    }

    /// Attempts.
    pub const fn attempts(&self) -> AttemptRepo<'_> {
        AttemptRepo::new(self)
    }

    /// Results.
    pub const fn results(&self) -> ResultRepo<'_> {
        ResultRepo::new(self)
    }

    /// Artifact rows. The bytes are handled by [`crate::ArtifactStore`].
    pub const fn artifacts(&self) -> ArtifactRepo<'_> {
        ArtifactRepo::new(self)
    }

    /// Jobs.
    pub const fn jobs(&self) -> JobRepo<'_> {
        JobRepo::new(self)
    }

    /// Webhook deliveries and the log of their attempts.
    pub const fn webhooks(&self) -> WebhookRepo<'_> {
        WebhookRepo::new(self)
    }

    /// Job items.
    pub const fn job_items(&self) -> JobItemRepo<'_> {
        JobItemRepo::new(self)
    }

    /// The crawl frontier.
    pub const fn crawl_frontier(&self) -> FrontierRepo<'_> {
        FrontierRepo::new(self)
    }

    /// The persona that asks a site for what no reader asks for.
    pub const fn site_scouts(&self) -> SiteScoutRepo<'_> {
        SiteScoutRepo::new(self)
    }

    /// The address a site's plain traffic leaves from under the pool.
    pub const fn site_exits(&self) -> SiteExitRepo<'_> {
        SiteExitRepo::new(self)
    }

    /// The response cache.
    pub const fn response_cache(&self) -> ResponseCacheRepo<'_> {
        ResponseCacheRepo::new(self)
    }

    /// The audit trail.
    pub const fn audit_events(&self) -> AuditRepo<'_> {
        AuditRepo::new(self)
    }

    /// Health events.
    pub const fn health_events(&self) -> HealthEventRepo<'_> {
        HealthEventRepo::new(self)
    }

    /// Self-test runs.
    pub const fn selftest_runs(&self) -> SelftestRepo<'_> {
        SelftestRepo::new(self)
    }

    /// Per-domain circuit breakers.
    pub const fn domain_breakers(&self) -> BreakerRepo<'_> {
        BreakerRepo::new(self)
    }

    /// Bytes through the forwarder.
    pub const fn bandwidth(&self) -> BandwidthRepo<'_> {
        BandwidthRepo::new(self)
    }
}

/// Applies what `pool`'s database has not, unless it is none to apply it to
/// ([`MigrationStatus::refusal`]).
async fn apply(pool: &PgPool) -> Result<(), StoreError> {
    if let Some(refusal) = status_of(pool).await?.refusal() {
        return Err(refusal);
    }
    MIGRATOR.run(pool).await?;
    Ok(())
}

/// What of the migrations this binary carries `pool`'s database has.
async fn status_of(pool: &PgPool) -> Result<MigrationStatus, StoreError> {
    // Read before the record: a migration that another process applies
    // meanwhile brings its tables and its record at once, and is then seen
    // without its tables, never without its record.
    let present: Vec<String> = sqlx::query_scalar(
        "SELECT rel.relname::text FROM pg_class rel
         JOIN pg_namespace space ON space.oid = rel.relnamespace
         WHERE space.nspname = current_schema() AND rel.relname::text = ANY($1)",
    )
    .bind(
        MIGRATOR
            .iter()
            .flat_map(|migration| created_tables(migration.sql.as_str()))
            .collect::<Vec<_>>(),
    )
    .fetch_all(pool)
    .await?;
    let table_exists: bool =
        sqlx::query_scalar("SELECT to_regclass('_sqlx_migrations') IS NOT NULL")
            .fetch_one(pool)
            .await?;
    let applied: Vec<(i64, bool, Vec<u8>)> = if table_exists {
        sqlx::query_as("SELECT version, success, checksum FROM _sqlx_migrations ORDER BY version")
            .fetch_all(pool)
            .await?
    } else {
        Vec::new()
    };

    let migrations: Vec<MigrationState> = MIGRATOR
        .iter()
        .filter(|migration| migration.migration_type.is_up_migration())
        .map(|migration| {
            let found = applied
                .iter()
                .find(|(version, success, _)| *version == migration.version && *success);
            MigrationState {
                version: migration.version,
                description: migration.description.to_string(),
                applied: found.is_some(),
                checksum_matches: found
                    .map(|(_, _, checksum)| checksum.as_slice() == &*migration.checksum),
            }
        })
        .collect();
    let unknown_versions = applied
        .iter()
        .map(|(version, _, _)| *version)
        .filter(|version| !MIGRATOR.version_exists(*version))
        .collect();
    let in_the_way = MIGRATOR
        .iter()
        .filter(|migration| {
            migrations
                .iter()
                .any(|state| state.version == migration.version && !state.applied)
        })
        .flat_map(|migration| created_tables(migration.sql.as_str()))
        .filter(|table| present.iter().any(|name| name == table))
        .map(str::to_owned)
        .collect();

    Ok(MigrationStatus {
        migrations,
        unknown_versions,
        in_the_way,
    })
}

/// The tables a migration creates, in its order: each `CREATE TABLE` begins
/// a line, as in every migration there is.
fn created_tables(sql: &str) -> impl Iterator<Item = &str> {
    sql.lines().filter_map(|line| {
        line.strip_prefix("CREATE TABLE ")?
            .split_whitespace()
            .next()
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use std::str::FromStr;
    use std::sync::Arc;

    use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

    use super::{MigrationState, MigrationStatus, Places, Store, refuse_when_fenced};

    /// Review of #98: a store's `Debug` names neither its password nor its
    /// address; a derived one printed its connect options in full.
    #[tokio::test]
    async fn a_stores_debug_shows_no_password() {
        let options =
            PgConnectOptions::from_str("postgres://kage:s3cret-pw@db.example:5432/kage").unwrap();
        let pool = PgPoolOptions::new().connect_lazy_with(options.clone());
        let store = Store {
            places: Places::of(&pool),
            pool,
            fenced: Arc::new(AtomicBool::new(false)),
            fence_heard: Arc::new(tokio::sync::watch::channel(false).0),
            options: Arc::new(options),
        };
        let shown = format!("{store:?}");
        assert!(!shown.contains("s3cret-pw"), "{shown}");
        assert!(shown.contains("fenced: false"), "{shown}");
    }

    /// Review of #98: a connection opened after the fence is refused.
    #[test]
    fn a_connection_opened_after_the_fence_is_refused() {
        let fenced = AtomicBool::new(false);
        assert!(refuse_when_fenced(&fenced).is_ok());
        fenced.store(true, Ordering::SeqCst);
        assert!(matches!(
            refuse_when_fenced(&fenced),
            Err(sqlx::Error::PoolClosed)
        ));
    }

    fn state(version: i64, applied: bool, checksum_matches: Option<bool>) -> MigrationState {
        MigrationState {
            version,
            description: format!("migration {version}"),
            applied,
            checksum_matches,
        }
    }

    #[test]
    fn a_fully_applied_schema_is_clean() {
        let status = MigrationStatus {
            migrations: vec![state(1, true, Some(true)), state(2, true, Some(true))],
            unknown_versions: Vec::new(),
            in_the_way: Vec::new(),
        };

        assert!(status.is_clean());
        assert_eq!(status.pending(), Vec::<i64>::new());
        assert_eq!(status.modified(), Vec::<i64>::new());
    }

    #[test]
    fn pending_modified_and_unknown_migrations_are_each_reported() {
        let pending = MigrationStatus {
            migrations: vec![state(1, true, Some(true)), state(2, false, None)],
            unknown_versions: Vec::new(),
            in_the_way: Vec::new(),
        };
        assert_eq!(pending.pending(), [2]);
        assert!(!pending.is_clean());

        let modified = MigrationStatus {
            migrations: vec![state(1, true, Some(false))],
            unknown_versions: Vec::new(),
            in_the_way: Vec::new(),
        };
        assert_eq!(modified.modified(), [1]);
        assert!(!modified.is_clean());

        let ahead = MigrationStatus {
            migrations: vec![state(1, true, Some(true))],
            unknown_versions: vec![9],
            in_the_way: Vec::new(),
        };
        assert!(!ahead.is_clean());
    }
}
