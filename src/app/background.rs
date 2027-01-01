//! Runs slow work on another thread and brings the result back to the UI.

use anyhow::anyhow;
use std::future::poll_fn;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Poll, Waker};

/// The result once there is one, and who to wake when it arrives.
struct Slot<T> {
    result: Option<anyhow::Result<T>>,
    waker: Option<Waker>,
}

/// Runs `work` on its own thread, then `done` on the UI thread. `done` always
/// runs, so a screen that says it is busy cannot stay that way.
pub(super) fn run<T: Send + 'static>(
    work: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
    done: impl FnOnce(anyhow::Result<T>) + 'static,
) {
    let slot = Arc::new(Mutex::new(Slot {
        result: None,
        waker: None,
    }));

    let remote = slot.clone();
    std::thread::spawn(move || {
        let result = catch_unwind(AssertUnwindSafe(work))
            .unwrap_or_else(|_| Err(anyhow!("something went wrong")));
        let mut slot = remote.lock().unwrap_or_else(PoisonError::into_inner);
        slot.result = Some(result);
        if let Some(waker) = slot.waker.take() {
            waker.wake();
        }
    });

    // Only fails when there is no event loop, and then there is no UI either.
    let _ = slint::spawn_local(async move {
        let result = poll_fn(|cx| {
            let mut slot = slot.lock().unwrap_or_else(PoisonError::into_inner);
            match slot.result.take() {
                Some(result) => Poll::Ready(result),
                None => {
                    slot.waker = Some(cx.waker().clone());
                    Poll::Pending
                }
            }
        })
        .await;
        done(result);
    });
}
