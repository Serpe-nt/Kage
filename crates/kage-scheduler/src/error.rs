//! Why the scheduler could not do something.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::task::Poll;

use kage_core::pacing::PacingError;
use kage_persona::PersonaError;
use kage_proxy::PoolError;
use kage_store::StoreError;

/// What [`SchedulerError::Panicked`] says: the panic's own text is made of
/// what the code had at hand, and is in no line of the log.
const PANICKED: &str = "it panicked, and the log has where (`panicked at`)";

/// Why the scheduler could not do something. None of these is an outcome
/// of a fetch: a fetch that fails still has an outcome.
#[derive(Debug, thiserror::Error)]
pub enum SchedulerError {
    /// The store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The proxy pool failed.
    #[error(transparent)]
    Pool(#[from] PoolError),
    /// The persona manager failed.
    #[error(transparent)]
    Persona(#[from] PersonaError),
    /// The request names pacing that does not exist or is not valid.
    #[error(transparent)]
    Pacing(#[from] PacingError),
    /// The URL has no host a policy could be looked up for.
    #[error("{0:?} has no host")]
    NoHost(String),
    /// The scheduler is shutting down.
    #[error("the scheduler is shutting down")]
    ShuttingDown,
    /// The task that ran the fetch panicked: a fault of Kage's own, not a
    /// stop (QA round three api-08).
    #[error("the fetch's task failed: {0}")]
    Panicked(String),
    /// The database could not be reached before a new fetch was stored:
    /// nothing was asked of a site, and the same order may be given again
    /// later (F683). What the lookup met.
    #[error(transparent)]
    NothingAsked(Box<Self>),
}

impl SchedulerError {
    /// Whether the scheduler failed because the database could not be
    /// reached: the store, or the store under the persona manager or the
    /// proxy pool, lost its connection or had none to give (a cut, a fenced
    /// store; [`StoreError::is_connection`]). Such a failure says nothing
    /// about the request, and asking again later may succeed (QA round four
    /// lock-01, review of #98).
    pub fn is_store_unreachable(&self) -> bool {
        self.store().is_some_and(StoreError::is_connection)
    }

    /// Whether the same write may succeed in a moment: the database could not
    /// be reached ([`Self::is_store_unreachable`]), and the store is not
    /// closed for good, as a fenced one is.
    pub(crate) fn is_store_away(&self) -> bool {
        self.store()
            .is_some_and(|error| error.is_connection() && !error.is_closed())
    }

    /// What the store said, under whatever part of the scheduler met it.
    fn store(&self) -> Option<&StoreError> {
        match self {
            Self::Store(store)
            | Self::Pool(PoolError::Store(store))
            | Self::Persona(
                PersonaError::Store(store) | PersonaError::Pool(PoolError::Store(store)),
            ) => Some(store),
            Self::NothingAsked(met) => met.store(),
            _ => None,
        }
    }

    /// What a lookup before a new fetch was stored met: as it is, but for a
    /// database out of reach ([`Self::NothingAsked`]).
    pub(crate) fn before_asking(self) -> Self {
        if self.is_store_unreachable() {
            Self::NothingAsked(Box::new(self))
        } else {
            self
        }
    }

    /// Whether a write under a job's lease found the job held by another
    /// claim, and wrote nothing ([`StoreError::LeaseLost`]; QA round four
    /// F249).
    pub const fn is_lease_lost(&self) -> bool {
        matches!(self, Self::Store(store) if store.is_lease_lost())
    }

    /// Whether the store refused a request's record that exists already
    /// ([`StoreError::is_record_conflict`]): for a request of a job, its
    /// request, an attempt or its result written meanwhile
    /// by another worker of the job (a claim that took the job over while
    /// the request was under way; QA round four F249, review of #113).
    pub fn is_record_conflict(&self) -> bool {
        matches!(self, Self::Store(store) if store.is_record_conflict())
    }

    /// What a fetch's task that did not return is: a panic is
    /// [`SchedulerError::Panicked`], a task cancelled by the runtime as it
    /// stops is [`SchedulerError::ShuttingDown`].
    pub(crate) fn of_join(error: &tokio::task::JoinError) -> Self {
        if error.is_panic() {
            Self::Panicked(PANICKED.to_owned())
        } else {
            Self::ShuttingDown
        }
    }
}

/// Runs `work` where it stands; a panic in it is [`SchedulerError::Panicked`],
/// as that of a task is, and not the end of whoever waits for it. What `work`
/// held is dropped.
///
/// # Errors
///
/// Fails when `work` panicked.
pub fn caught<T>(work: impl Future<Output = T>) -> impl Future<Output = Result<T, SchedulerError>> {
    let mut work = Box::pin(work);
    std::future::poll_fn(move |context| {
        catch_unwind(AssertUnwindSafe(|| work.as_mut().poll(context))).map_or_else(
            |_| Poll::Ready(Err(SchedulerError::Panicked(PANICKED.to_owned()))),
            |polled| polled.map(Ok),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::{SchedulerError, caught};

    #[tokio::test]
    async fn a_panic_is_an_error_and_what_was_held_is_let_go() {
        assert_eq!(caught(async { 1 }).await.unwrap(), 1);
        let lock = tokio::sync::Mutex::new(());
        let work = async {
            let _held = lock.lock().await;
            tokio::task::yield_now().await;
            panic!("a page that cannot be read");
        };
        let error = caught(work).await.unwrap_err();
        assert!(matches!(error, SchedulerError::Panicked(_)));
        assert!(lock.try_lock().is_ok());
    }

    #[tokio::test]
    async fn a_panicked_task_is_no_stop_and_a_cancelled_one_is() {
        // api-08: a panic was answered "the server is stopping".
        let panicked =
            tokio::spawn(async { panic!("adding a duration to a timestamp overflowed") })
                .await
                .unwrap_err();
        let error = SchedulerError::of_join(&panicked);
        assert!(matches!(error, SchedulerError::Panicked(_)));
        // Where it panicked is in the log, its text is not.
        assert!(!error.to_string().contains("overflowed"), "{error}");
        let task = tokio::spawn(std::future::pending::<()>());
        task.abort();
        let cancelled = task.await.unwrap_err();
        assert!(matches!(
            SchedulerError::of_join(&cancelled),
            SchedulerError::ShuttingDown
        ));
    }

    /// Review of #98: a database out of reach, under whatever part of the
    /// scheduler met it, and nothing else, is a store that cannot be
    /// reached.
    #[test]
    fn only_a_database_out_of_reach_is_a_store_that_cannot_be_reached() {
        use kage_persona::PersonaError;
        use kage_proxy::PoolError;
        use kage_store::StoreError;
        let cut = || StoreError::Unreachable(std::time::Duration::from_secs(3));
        for unreachable in [
            SchedulerError::Store(cut()),
            SchedulerError::Pool(PoolError::Store(cut())),
            SchedulerError::Persona(PersonaError::Store(cut())),
            SchedulerError::Persona(PersonaError::Pool(PoolError::Store(cut()))),
        ] {
            assert!(unreachable.is_store_unreachable(), "{unreachable}");
        }
        for other in [
            SchedulerError::Store(StoreError::Unnamed),
            SchedulerError::ShuttingDown,
            SchedulerError::NoHost("x".to_owned()),
        ] {
            assert!(!other.is_store_unreachable(), "{other}");
        }
    }
}
