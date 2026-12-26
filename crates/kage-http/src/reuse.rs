//! Keeping a request on the connection the one before it left (spec §9,
//! F32).
//!
//! A browser sends a preflight and the request after it on one connection,
//! and a redirect to the same origin too. On HTTP/2 wreq does the same: the
//! connection is shared. On HTTP/1.1 a connection goes back to wreq's pool
//! only once its task has run again after the last byte, and a request that
//! comes sooner starts a second connection at once. The site would then see
//! one more connection than a browser opens, now and then.
//!
//! So a request that follows on a connection that was just freed runs inside
//! [`on_freed_connection`]. The connector layer here then lets the pool have
//! its turn before it connects ([`PATIENCE`]), and gives up when the request
//! has got its connection meanwhile, which [`connection_taken`] says. A
//! connection the server closed instead costs that wait, once.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::sync::oneshot;
use tokio::time::Instant;
use tower::layer::util::Stack;
use tower::{Layer, Service};

use crate::timing::ConnectTimingLayer;

/// How long a new connection waits for the one that was just freed. The pool
/// has it as soon as its task runs, well within a millisecond on an idle
/// machine.
const PATIENCE: Duration = Duration::from_secs(1);

/// How long anything waits for a connection that is about to be free, for a
/// client that gives a new one `connect_timeout`: at least half of that is
/// left to connect.
fn patience(connect_timeout: Duration) -> Duration {
    PATIENCE.min(connect_timeout / 2)
}

/// Until when the rest of an answer nobody wants (a preflight's, a
/// redirect's) is read for the sake of its connection. A browser sends the
/// next request once it has the headers; a body that never ends must not
/// take the request's time (F567).
pub(crate) fn worth_reading_until(deadline: Instant, connect_timeout: Duration) -> Instant {
    deadline.min(Instant::now() + patience(connect_timeout))
}

tokio::task_local! {
    /// The request this task sends on a connection that was just freed.
    static FOLLOWING: Arc<Following>;
}

/// A request that expects to find its connection in the pool.
#[derive(Debug, Default)]
struct Following {
    state: Mutex<State>,
}

#[derive(Debug, Default)]
enum State {
    /// Nobody asked for a new connection yet.
    #[default]
    Expecting,
    /// A new connection waits to be called off.
    Waiting(oneshot::Sender<()>),
    /// The request has a connection, or had its chance: the next attempt
    /// connects at once.
    Done,
}

impl Following {
    /// What a new connection has to wait for; `None` when it is to be made
    /// at once.
    fn wait(&self) -> Option<oneshot::Receiver<()>> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if !matches!(*state, State::Expecting) {
            *state = State::Done;
            return None;
        }
        let (sender, receiver) = oneshot::channel();
        *state = State::Waiting(sender);
        Some(receiver)
    }

    fn taken(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let State::Waiting(waits) = std::mem::replace(&mut *state, State::Done) {
            // It may have waited long enough already.
            let _ = waits.send(());
        }
    }
}

/// Runs the sending of a request whose connection was just freed by the
/// request before it.
pub(crate) async fn on_freed_connection<F: Future>(send: F) -> F::Output {
    FOLLOWING.scope(Arc::default(), send).await
}

/// Says that the request this task sends has its connection. wreq asks for
/// the cookies of a request at that moment and at no other.
pub(crate) fn connection_taken() {
    let _ = FOLLOWING.try_with(|following| following.taken());
}

/// A connection nobody needs any more.
#[derive(Debug, thiserror::Error)]
#[error("the request found its connection in the pool")]
struct NotNeeded;

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// The layers of a client's connector, whose connections get
/// `connect_timeout`. The wait is around the measurement: it is no part of
/// the time a connection takes, and one that is called off never began.
pub(crate) fn connector_layers(connect_timeout: Duration) -> Stack<ConnectTimingLayer, ReuseLayer> {
    Stack::new(ConnectTimingLayer, ReuseLayer::within(connect_timeout))
}

/// The connector layer: see the module's documentation.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ReuseLayer {
    /// How long a connection waits.
    patience: Duration,
}

impl ReuseLayer {
    /// The layer of a client that gives a connection `connect_timeout`,
    /// which the wait is part of: at least half of it is left to connect.
    pub(crate) fn within(connect_timeout: Duration) -> Self {
        Self {
            patience: patience(connect_timeout),
        }
    }
}

impl<S> Layer<S> for ReuseLayer {
    type Service = Reuse<S>;

    fn layer(&self, inner: S) -> Self::Service {
        Reuse {
            inner,
            patience: self.patience,
        }
    }
}

/// The service [`ReuseLayer`] wraps a connector in.
#[derive(Debug, Clone)]
pub(crate) struct Reuse<S> {
    inner: S,
    patience: Duration,
}

impl<S, Request> Service<Request> for Reuse<S>
where
    S: Service<Request, Error = BoxError>,
    S::Future: Send + 'static,
{
    type Response = S::Response;
    type Error = BoxError;
    type Future = Pin<Box<dyn Future<Output = Result<S::Response, BoxError>> + Send>>;

    fn poll_ready(&mut self, context: &mut Context<'_>) -> Poll<Result<(), BoxError>> {
        self.inner.poll_ready(context)
    }

    fn call(&mut self, request: Request) -> Self::Future {
        // Asked for while the request's own future is polled, as the timing
        // layer is. The connector does nothing before it is polled.
        let wait = FOLLOWING
            .try_with(|following| following.wait())
            .ok()
            .flatten();
        let connecting = self.inner.call(request);
        let patience = self.patience;
        match wait {
            None => Box::pin(connecting),
            Some(wait) => Box::pin(async move {
                if tokio::time::timeout(patience, wait).await.is_ok() {
                    return Err(NotNeeded.into());
                }
                connecting.await
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use tokio::time::Instant;
    use tower::{Layer, Service, service_fn};

    use super::{
        BoxError, PATIENCE, ReuseLayer, connection_taken, connector_layers, on_freed_connection,
    };
    use crate::timing::{self, Phases};

    /// A connector that counts the connections it makes.
    fn connector(
        made: &Arc<AtomicUsize>,
    ) -> impl Service<(), Response = (), Error = BoxError, Future: Send + 'static> + use<> {
        let made = Arc::clone(made);
        ReuseLayer::within(Duration::from_secs(15)).layer(service_fn(move |()| {
            let made = Arc::clone(&made);
            async move {
                made.fetch_add(1, Ordering::SeqCst);
                Ok::<(), BoxError>(())
            }
        }))
    }

    #[tokio::test(start_paused = true)]
    async fn a_connection_is_not_made_when_the_pool_had_one_after_all() {
        let made = Arc::new(AtomicUsize::new(0));
        let mut connector = connector(&made);
        // wreq drives the attempt on its own once the pool was faster.
        let attempt = on_freed_connection(async {
            let attempt = tokio::spawn(connector.call(()));
            tokio::task::yield_now().await;
            connection_taken();
            attempt.await
        })
        .await;
        assert!(attempt.unwrap().is_err());
        assert_eq!(made.load(Ordering::SeqCst), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_connection_that_does_not_come_back_is_replaced() {
        let made = Arc::new(AtomicUsize::new(0));
        let mut connector = connector(&made);
        let started = Instant::now();
        on_freed_connection(async {
            connector.call(()).await.unwrap();
            assert_eq!(started.elapsed(), PATIENCE);
            // The one wait was all.
            connector.call(()).await.unwrap();
        })
        .await;
        assert_eq!(started.elapsed(), PATIENCE);
        assert_eq!(made.load(Ordering::SeqCst), 2);
    }

    /// The pooled connection turned out to be closed: wreq tries again, and
    /// that attempt is needed.
    #[tokio::test(start_paused = true)]
    async fn a_second_attempt_after_a_dead_connection_connects_at_once() {
        let made = Arc::new(AtomicUsize::new(0));
        let mut connector = connector(&made);
        let started = Instant::now();
        on_freed_connection(async {
            connection_taken();
            connector.call(()).await.unwrap();
        })
        .await;
        assert_eq!(started.elapsed(), Duration::ZERO);
        assert_eq!(made.load(Ordering::SeqCst), 1);
    }

    /// What a request that hung is reported to have waited for, and what its
    /// connection is said to have cost.
    #[tokio::test(start_paused = true)]
    async fn the_wait_is_no_part_of_the_connections_time() {
        let made = Arc::new(AtomicUsize::new(0));
        let took = Duration::from_millis(70);
        let mut connector = connector_layers(Duration::from_secs(15)).layer(service_fn({
            let made = Arc::clone(&made);
            move |()| {
                let made = Arc::clone(&made);
                async move {
                    tokio::time::sleep(took).await;
                    made.fetch_add(1, Ordering::SeqCst);
                    Ok::<(), BoxError>(())
                }
            }
        }));

        let called_off = Phases::new();
        let attempt = timing::observe(
            Arc::clone(&called_off),
            on_freed_connection(async {
                let attempt = tokio::spawn(connector.call(()));
                tokio::task::yield_now().await;
                connection_taken();
                attempt.await
            }),
        )
        .await;
        assert!(attempt.unwrap().is_err());
        assert!(!called_off.is_connecting());
        assert_eq!(made.load(Ordering::SeqCst), 0);

        let replaced = Phases::new();
        timing::observe(
            Arc::clone(&replaced),
            on_freed_connection(async { connector.call(()).await.unwrap() }),
        )
        .await;
        assert_eq!(replaced.setup().connect, Some(took));
    }

    #[test]
    fn the_wait_leaves_time_to_connect() {
        let patience = |timeout: Duration| ReuseLayer::within(timeout).patience;
        assert_eq!(patience(Duration::from_secs(15)), PATIENCE);
        assert_eq!(
            patience(Duration::from_millis(800)),
            Duration::from_millis(400)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn any_other_request_connects_at_once() {
        let made = Arc::new(AtomicUsize::new(0));
        let started = Instant::now();
        connector(&made).call(()).await.unwrap();
        assert_eq!(started.elapsed(), Duration::ZERO);
        assert_eq!(made.load(Ordering::SeqCst), 1);
    }
}
