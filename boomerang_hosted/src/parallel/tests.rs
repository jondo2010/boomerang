//! Checks worker dispatch and failure retention across callback panics.

use super::*;
use boomerang_runtime::execution::invocation::CallbackOutcome;
use std::{
    cell::RefCell,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};

/// Panicking frame whose destructor checks retained failure evidence.
struct PanicPayload {
    /// Signal inspected during destruction.
    signal: HostedSignal,
    /// Counts destruction after the failure reaches the signal.
    dropped: Arc<AtomicUsize>,
}

impl Drop for PanicPayload {
    fn drop(&mut self) {
        if self.signal.failure() == Some(ExecutionError::Platform) {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl CallbackFrame for PanicPayload {
    type Journal = ();

    fn run(self, _: &mut (), _: &mut impl FnMut(ExecutionError)) -> CallbackOutcome {
        std::panic::panic_any(self)
    }
}

#[test]
fn panic_failure_precedes_panic_payload_destruction() {
    let signal = HostedSignal::default();
    let dropped = Arc::new(AtomicUsize::new(0));
    let outcome = run_frame(
        PanicPayload {
            signal: signal.clone(),
            dropped: Arc::clone(&dropped),
        },
        &mut (),
        &signal,
        EnclaveId::new("parallel"),
        Default::default(),
        || false,
    );

    assert_eq!(outcome.actual, ActualInvocation::Failed);
    assert_eq!(outcome.effect, OutputOutcome::NotReported);
    assert_eq!(dropped.load(Ordering::Relaxed), 1);
}

/// An abort selected before helper entry cancels the frame.
#[test]
fn queued_frame_does_not_start_after_abort() {
    let signal = HostedSignal::default();
    let outcome = run_frame(
        PanicPayload {
            signal: signal.clone(),
            dropped: Arc::new(AtomicUsize::new(0)),
        },
        &mut (),
        &signal,
        EnclaveId::new("parallel"),
        Default::default(),
        || true,
    );
    assert_eq!(outcome.actual, ActualInvocation::Skipped);
    assert_eq!(signal.failure(), None);
}

#[test]
fn pool_drop_joins_all_started_helpers() {
    /// Thread-local counter that proves the helper exited.
    struct ThreadExit(
        #[doc = "Number of helpers that completed thread-local cleanup."] Arc<AtomicUsize>,
    );

    impl Drop for ThreadExit {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    thread_local! {
        static EXIT: RefCell<Option<ThreadExit>> = const { RefCell::new(None) };
    }

    let exited = Arc::new(AtomicUsize::new(0));
    let workers = ParallelWorkers::new(2).unwrap();
    workers.pool.as_ref().unwrap().broadcast(|_| {
        EXIT.with(|exit| *exit.borrow_mut() = Some(ThreadExit(Arc::clone(&exited))));
    });

    drop(workers);
    assert_eq!(exited.load(Ordering::Relaxed), 2);
}
