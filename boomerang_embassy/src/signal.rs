//! Wake the Embassy task when a producer reports progress or failure.

use boomerang_runtime::{
    error::ExecutionError,
    execution::failure::{FailureSignal, WaitRegistration, WakeToken},
};
use core::cell::RefCell;
use embassy_sync::{
    blocking_mutex::{raw::CriticalSectionRawMutex, Mutex},
    signal::Signal,
};

/// Tracks wake requests independently of task notifications.
struct State {
    /// First failure that stops execution.
    cause: Option<ExecutionError>,
    /// Publication counter for stale wait detection.
    revision: u64,
    /// True until the runtime consumes the wake request.
    pending: bool,
}

impl State {
    /// Marks a wake pending and records failure if the counter overflows.
    fn publish(&mut self) {
        if let Some(revision) = self.revision.checked_add(1) {
            self.revision = revision;
        } else {
            self.cause
                .get_or_insert(ExecutionError::GenerationExhausted);
        }
        self.pending = true;
    }
}

/// Retained failure and notifications for one application runner.
///
/// Multiple producers use the same signal. Exactly one task consumes its notifications.
/// Separate application runners require separate signals.
pub struct EmbassySignal {
    /// Protects wake requests and the first failure across producers.
    state: Mutex<CriticalSectionRawMutex, RefCell<State>>,
    /// Wakes the single consumer even when several requests arrive together.
    notification: Signal<CriticalSectionRawMutex, ()>,
}

impl EmbassySignal {
    /// Creates an empty signal without board setup or allocation.
    pub const fn new() -> Self {
        Self {
            state: Mutex::new(RefCell::new(State {
                cause: None,
                revision: 0,
                pending: false,
            })),
            notification: Signal::new(),
        }
    }
    /// Waits for one coalesced task notification.
    ///
    /// This operation preserves the runtime's pending wake and first failure.
    /// Only the application runner consumes notifications while `run` borrows the application.
    /// Cancellation preserves published notifications but can retain a stale task waker until the next publication or wait.
    pub async fn wait(&self) {
        self.notification.wait().await;
    }
}
impl Default for EmbassySignal {
    fn default() -> Self {
        Self::new()
    }
}
impl AsRef<EmbassySignal> for EmbassySignal {
    fn as_ref(&self) -> &Self {
        self
    }
}
impl FailureSignal for EmbassySignal {
    fn latch(&self, error: ExecutionError) {
        self.state.lock(|cell| {
            {
                let mut state = cell.borrow_mut();
                state.cause.get_or_insert(error);
                state.publish();
            }
            self.notification.signal(());
        });
    }
    fn failure(&self) -> Option<ExecutionError> {
        self.state.lock(|cell| cell.borrow().cause)
    }
    fn token(&self) -> WakeToken {
        self.state
            .lock(|cell| WakeToken::new(cell.borrow().revision))
    }
    fn publish(&self) {
        self.state.lock(|cell| {
            cell.borrow_mut().publish();
            self.notification.signal(());
        });
    }
    fn register(&self, observed: WakeToken) -> WaitRegistration {
        self.state.lock(|cell| {
            let state = cell.borrow();
            if observed.revision() != state.revision || state.pending || state.cause.is_some() {
                WaitRegistration::Ready
            } else {
                WaitRegistration::Armed
            }
        })
    }
    fn take_wake(&self) -> bool {
        self.state.lock(|cell| {
            self.notification.reset();
            core::mem::replace(&mut cell.borrow_mut().pending, false)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revision_exhaustion_retains_failure_without_wrapping() {
        let signal = EmbassySignal::new();
        signal
            .state
            .lock(|cell| cell.borrow_mut().revision = u64::MAX);
        signal.publish();
        assert_eq!(signal.token(), WakeToken::new(u64::MAX));
        assert_eq!(signal.failure(), Some(ExecutionError::GenerationExhausted));
        assert!(signal.take_wake());
        assert_eq!(signal.register(signal.token()), WaitRegistration::Ready);
    }

    #[test]
    fn revision_exhaustion_preserves_an_earlier_cause() {
        let signal = EmbassySignal::new();
        signal.latch(ExecutionError::Platform);
        signal
            .state
            .lock(|cell| cell.borrow_mut().revision = u64::MAX);
        signal.publish();
        assert_eq!(signal.failure(), Some(ExecutionError::Platform));
        assert_eq!(signal.token(), WakeToken::new(u64::MAX));
    }
}
