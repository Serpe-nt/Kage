//! The store's error type.

/// Why a store operation failed.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// The database refused or could not run the statement.
    #[error("database error: {0}")]
    Database(#[source] sqlx::Error),
    /// A row with the same unique key already exists.
    #[error("conflict on {constraint}")]
    Conflict {
        /// Name of the violated constraint.
        constraint: String,
    },
    /// A migration could not be applied.
    #[error("migration error: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),
    /// The database is of a release before 3.0.0. Nothing in it was changed.
    #[error(
        "the database is of a release before 3.0.0, which this one does not take over, and \
         nothing in it was changed: start with an empty database (docs/runbooks/fetching.md, \
         \"Upgrading from 2.x\")"
    )]
    OlderRelease,
    /// The database has tables of these names, and no record that Kage's
    /// migrations made them (F588): the record is lost, or they are another
    /// program's. Nothing in it was changed.
    #[error(
        "the database already has tables that Kage creates ({}), without the record of its \
         migrations, and nothing in it was changed: start with an empty database \
         (docs/runbooks/fetching.md, \"Tables without their record\")",
        first_names(.0)
    )]
    TablesInTheWay(Vec<String>),
    /// A stored value does not parse back into its type. The schema's CHECK
    /// constraints make this unreachable for data written by this version.
    #[error("stored value in {table}.{column} is invalid: {reason}")]
    Corrupt {
        /// The table.
        table: &'static str,
        /// The column.
        column: &'static str,
        /// What is wrong with the value.
        reason: String,
    },
    /// A value is too large for its column.
    #[error("{column} is out of range for {table}")]
    OutOfRange {
        /// The table.
        table: &'static str,
        /// The column.
        column: &'static str,
    },
    /// The store's sessions carry no name of its own, so its sessions
    /// cannot be told from another process's.
    #[error("the store's sessions carry no name of its own")]
    Unnamed,
    /// The database did not answer within the time given.
    #[error("the database did not answer within {0:?}")]
    Unreachable(std::time::Duration),
    /// A write of a job under a lease that is not the writer's any more:
    /// another claim took the job (its lease ran out), the job was given
    /// back or ended, or it is gone. Nothing was written. The writer
    /// stops working the job and writes nothing more of it; whoever holds
    /// it now finds it as it stands (QA round four, F249).
    #[error("job {job} is not held under this lease any more")]
    LeaseLost {
        /// The job.
        job: kage_core::ids::JobId,
    },
    /// A write under a job's lease named a request of another job, and
    /// nothing was written. The job is still the writer's: this is no
    /// [`StoreError::LeaseLost`] (review of #113).
    #[error("request {request} is not one of job {job}'s")]
    OtherJob {
        /// The request.
        request: kage_core::ids::RequestId,
        /// The job the write was made for.
        job: kage_core::ids::JobId,
    },
    /// A `POST` was not marked as about to be sent, and is not sent: another
    /// worker of its job has marked it since, or it has ended (F628).
    #[error("request {request} was sent or ended by another worker meanwhile")]
    SentElsewhere {
        /// The request.
        request: kage_core::ids::RequestId,
    },
}

/// The first three of `names`, and how many more there are.
fn first_names(names: &[String]) -> String {
    match names {
        [first, second, third, _, ..] => {
            format!("{first}, {second}, {third} and {} more", names.len() - 3)
        }
        few => few.join(", "),
    }
}

impl From<sqlx::Error> for StoreError {
    fn from(error: sqlx::Error) -> Self {
        if let sqlx::Error::Database(database) = &error
            && database.is_unique_violation()
        {
            return Self::Conflict {
                constraint: database
                    .constraint()
                    .unwrap_or("unique constraint")
                    .to_owned(),
            };
        }
        Self::Database(error)
    }
}

/// The unique constraints of a request's record: the request's id, an
/// attempt's number, the request's one result.
const RECORD_CONSTRAINTS: [&str; 3] = [
    "requests_pkey",
    "attempts_request_id_n_key",
    "results_request_id_key",
];

impl StoreError {
    /// Whether the error is a unique-key conflict.
    pub const fn is_conflict(&self) -> bool {
        matches!(self, Self::Conflict { .. })
    }

    /// Whether the error is a request's record written twice: the request
    /// itself, its attempt of one number or its result, which exist
    /// already. A request of a job that two of its workers ran at once (a
    /// claim that took the job over while the other's attempt was under
    /// way) is refused so (QA round four F249, review of #113), and so is a
    /// `POST` that the other has sent ([`StoreError::SentElsewhere`]).
    pub fn is_record_conflict(&self) -> bool {
        match self {
            Self::Conflict { constraint } => RECORD_CONSTRAINTS.contains(&constraint.as_str()),
            Self::SentElsewhere { .. } => true,
            _ => false,
        }
    }

    /// Whether the error is an attempt whose number the request has
    /// already: another worker of the job wrote it first.
    pub fn is_attempt_number_taken(&self) -> bool {
        matches!(
            self,
            Self::Conflict { constraint } if constraint == RECORD_CONSTRAINTS[1]
        )
    }

    /// Whether the error is an attempt that is stored already, this very
    /// one: an earlier write of it arrived whose answer was lost.
    pub fn is_attempt_written(&self) -> bool {
        matches!(self, Self::Conflict { constraint } if constraint == "attempts_pkey")
    }

    /// Whether a write of a job was refused because its lease is not the
    /// writer's any more ([`StoreError::LeaseLost`]).
    pub const fn is_lease_lost(&self) -> bool {
        matches!(self, Self::LeaseLost { .. })
    }

    /// Whether the store is closed, as a fenced one is: nothing it is asked
    /// for succeeds any more.
    pub const fn is_closed(&self) -> bool {
        matches!(self, Self::Database(sqlx::Error::PoolClosed))
    }

    /// Whether the same write may succeed in a moment: the database could not
    /// be reached ([`Self::is_connection`]), and the store is not closed for
    /// good, as a fenced one is.
    pub fn is_away(&self) -> bool {
        self.is_connection() && !self.is_closed()
    }

    /// Whether the database could not be reached or could not run the
    /// statement now, whatever the statement: the connection failed or was
    /// ended, the pool had none to give or was closed (a fenced store), or
    /// Postgres refused for the moment (out of connections or resources,
    /// shutting down, a serialization failure or a deadlock), or ended the
    /// statement at the store's time limit (F365). Such a
    /// failure says nothing about what was written, and the same write may
    /// succeed later. Every other error is the statement's own and fails
    /// again the same way (QA round four lock-01, review of #98).
    pub fn is_connection(&self) -> bool {
        match self {
            Self::Unreachable(_) => true,
            Self::Database(error) => match error {
                sqlx::Error::Io(_)
                | sqlx::Error::Tls(_)
                | sqlx::Error::Protocol(_)
                | sqlx::Error::PoolTimedOut
                | sqlx::Error::PoolClosed
                | sqlx::Error::WorkerCrashed
                | sqlx::Error::BeginFailed => true,
                sqlx::Error::Database(database) => database
                    .code()
                    .is_some_and(|code| transient_sqlstate(&code)),
                _ => false,
            },
            _ => false,
        }
    }
}

/// Whether a SQLSTATE says that the database cannot run the statement now:
/// class 08 (connection exception), 53 (insufficient resources) but for
/// 53100 (a full disk stays full: an item that waited for it would ask its
/// site again every minute until it may wait no longer), 57P01 to 57P05
/// (an administrator, a crash or an idle timeout ended the session), 57014
/// and 55P03 (the statement, or its wait for a lock, reached the store's
/// limit and changed nothing: work of a size that could reach it every time
/// has no limit but on its waits, F365; an administrator who cancels a
/// statement is told the same way), 25006
/// (a read-only server: a standby that a failover has not promoted yet),
/// 40001 (serialization failure) and 40P01 (deadlock).
fn transient_sqlstate(code: &str) -> bool {
    code.starts_with("08")
        || (code.starts_with("53") && code != "53100")
        || matches!(
            code,
            "57P01"
                | "57P02"
                | "57P03"
                | "57P04"
                | "57P05"
                | "57014"
                | "55P03"
                | "25006"
                | "40001"
                | "40P01"
        )
}

#[cfg(test)]
mod tests {
    use super::StoreError;

    /// Review of #98: only a failure of the connection, never one of the
    /// statement, is a store that cannot be reached.
    #[test]
    fn only_a_failed_connection_is_a_store_that_cannot_be_reached() {
        for reached in [
            StoreError::from(sqlx::Error::PoolClosed),
            StoreError::from(sqlx::Error::PoolTimedOut),
            StoreError::from(sqlx::Error::WorkerCrashed),
            StoreError::from(sqlx::Error::Io(std::io::Error::from(
                std::io::ErrorKind::ConnectionReset,
            ))),
            StoreError::from(sqlx::Error::Protocol("unexpected end".to_owned())),
            StoreError::Unreachable(std::time::Duration::from_secs(3)),
        ] {
            assert!(reached.is_connection(), "{reached}");
        }
        for own in [
            StoreError::from(sqlx::Error::RowNotFound),
            StoreError::Conflict {
                constraint: "pk".to_owned(),
            },
            StoreError::Corrupt {
                table: "jobs",
                column: "state",
                reason: "unknown".to_owned(),
            },
            StoreError::OutOfRange {
                table: "jobs",
                column: "items_total",
            },
            StoreError::Unnamed,
            // A lease taken over is not waited out: the job is another's.
            StoreError::LeaseLost {
                job: kage_core::ids::JobId::new(),
            },
        ] {
            assert!(!own.is_connection(), "{own}");
            assert_eq!(
                own.is_lease_lost(),
                matches!(own, StoreError::LeaseLost { .. })
            );
        }
        for (code, transient) in [
            ("08006", true),
            ("08P01", true),
            ("53300", true),
            ("53200", true),
            ("53100", false),
            ("25006", true),
            ("57P01", true),
            ("57P03", true),
            ("40001", true),
            ("40P01", true),
            ("P0001", false),
            ("23505", false),
            ("22P02", false),
            ("42501", false),
            ("57014", true),
            ("55P03", true),
        ] {
            assert_eq!(super::transient_sqlstate(code), transient, "{code}");
        }
    }

    #[test]
    fn non_database_errors_are_not_conflicts() {
        let error = StoreError::from(sqlx::Error::RowNotFound);

        assert!(matches!(error, StoreError::Database(_)));
        assert!(!error.is_conflict());
        assert!(error.to_string().starts_with("database error"));
    }

    #[test]
    fn messages_name_the_table_and_column() {
        let corrupt = StoreError::Corrupt {
            table: "proxies",
            column: "state",
            reason: "unknown ProxyState \"zombie\"".to_owned(),
        };
        assert_eq!(
            corrupt.to_string(),
            "stored value in proxies.state is invalid: unknown ProxyState \"zombie\""
        );

        let range = StoreError::OutOfRange {
            table: "jobs",
            column: "items_total",
        };
        assert_eq!(range.to_string(), "items_total is out of range for jobs");

        let conflict = StoreError::Conflict {
            constraint: "sessions_pkey".to_owned(),
        };
        assert!(conflict.is_conflict());
        assert_eq!(conflict.to_string(), "conflict on sessions_pkey");
    }
}
