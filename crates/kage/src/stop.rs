//! What a command that opened a browser does when it is told to stop, by
//! Ctrl-C or a SIGTERM: it ends its work, closes the browser and says so.
//! Told a second time, it leaves at once (F675).

use std::future::Future;

use tokio::sync::watch;

use crate::serve::shutdown_signal;

/// The exit code of a command that was told twice to stop: what a shell
/// gives one that Ctrl-C ended.
const EXIT_LEFT_AT_ONCE: i32 = 130;

/// What a command that was told to stop says while it closes its browser.
pub(crate) const CLOSING: &str =
    "stopped: waiting for the browser to close; Ctrl-C again leaves it to the sidecar";

/// Whether, and when, a command was told to stop ([`stoppable`]).
#[derive(Debug)]
pub(crate) struct Told(watch::Receiver<bool>);

impl Told {
    /// Resolves once the command was told to stop, at once when it was
    /// already.
    pub(crate) async fn wait(&mut self) {
        // The sender is there for as long as the work runs.
        let _ = self.0.wait_for(|told| *told).await;
    }
}

/// Runs `work` to its end. The first signal is told to it and stops nothing
/// by itself: the work decides what it cuts, and closes what it opened. A
/// second one ends the process.
pub(crate) async fn stoppable<T>(work: impl AsyncFnOnce(Told) -> T) -> T {
    let (tell, told) = watch::channel(false);
    let work = work(Told(told));
    tokio::pin!(work);
    tokio::select! {
        biased;
        done = &mut work => done,
        () = shutdown_signal() => {
            tracing::warn!("{CLOSING}");
            let _ = tell.send(true);
            or_leave(work).await
        }
    }
}

/// Finishes what a command that was told to stop has left to do, or leaves
/// at once when it is told again: once a signal was listened for, none ends
/// the process by itself any more.
pub(crate) async fn or_leave<T>(work: impl Future<Output = T>) -> T {
    tokio::select! {
        biased;
        () = shutdown_signal() => {
            tracing::warn!("told to stop again: leaving at once");
            std::process::exit(EXIT_LEFT_AT_ONCE)
        }
        done = work => done,
    }
}
