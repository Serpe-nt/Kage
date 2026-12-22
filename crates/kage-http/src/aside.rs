//! Reading a body off the async threads: decoding a page and judging it
//! takes as long as the page is large, and an async thread that does it
//! serves nobody meanwhile.

/// Up to how many bytes a body is read where it is: decoding and judging
/// a page of that size takes a fraction of a millisecond, and is not worth a
/// change of threads.
pub const READ_IN_PLACE_BYTES: usize = 16 * 1024;

/// Runs `read`, whose time grows with a body of `bytes` bytes, on a
/// blocking thread, or in place when the body is small
/// ([`READ_IN_PLACE_BYTES`]). A panic of `read` is the caller's, as if it
/// had run in place.
pub async fn read<T, F>(bytes: usize, read: F) -> T
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    if bytes <= READ_IN_PLACE_BYTES {
        return read();
    }
    match tokio::task::spawn_blocking(read).await {
        Ok(done) => done,
        Err(error) => match error.try_into_panic() {
            Ok(panic) => std::panic::resume_unwind(panic),
            // Never aborted, so never begun: the runtime is shutting down,
            // and drops the caller where it waits.
            Err(_) => std::future::pending().await,
        },
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use std::thread;

    use super::{READ_IN_PLACE_BYTES, read};

    #[tokio::test]
    async fn a_large_body_is_read_on_another_thread_and_a_small_one_in_place() {
        let here = thread::current().id();
        for bytes in [0, READ_IN_PLACE_BYTES] {
            assert_eq!(read(bytes, || thread::current().id()).await, here);
        }
        let there = read(READ_IN_PLACE_BYTES + 1, || thread::current().id()).await;
        assert_ne!(there, here);
    }

    #[tokio::test]
    async fn a_panic_of_the_reading_is_the_callers() {
        for bytes in [0, READ_IN_PLACE_BYTES + 1] {
            let read = tokio::spawn(read(bytes, || -> () { panic!("a reading that fails") }));
            let panic = read.await.unwrap_err().into_panic();
            assert_eq!(panic.downcast_ref(), Some(&"a reading that fails"));
        }
    }
}
