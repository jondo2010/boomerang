//! Retained wake notifications for native application workers.
//!
//! A worker receives one [`HostedSignal`] from a shared group during deployment startup.
//! Clones refer to that worker's notification state; each group member has one notification consumer.
//! Publishing a normal wake affects only that worker.
//! Latching a failure wakes every group member.
//! Standalone application wiring uses [`HostedSignal::default`] for a one-worker group.
//!
//! # Wait protocol
//!
//! A worker captures a wake token before it inspects application prerequisites.
//! Publication retains both a pending flag and an increasing revision.
//! Consuming the pending flag does not invalidate evidence that an earlier token predates publication.
//! `FailureSignal::register` checks that evidence before [`HostedSignal::wait`] receives from a bounded wake channel.
//! Every return, including timeout or a spurious wake, requests another prerequisite inspection.
//!
//! # Failure ownership
//!
//! A standalone group retains its own first failure.
//! Deployment setup shares the coordinator's immutable first-cause cell with every worker signal.
//! One weak observer closure submits failure candidates to that coordinator.
//! Signal handles retain the selected cause after native deployment control retires.
//! The weak reference prevents a control-and-signal ownership cycle.
//!
//! Wake channels coalesce requests without waiting for transport capacity.
//! The channel library owns native sleeper registration and wakeup synchronization.
//! Atomic revisions and pending evidence preserve the portable notification contract across channel receipt.
//! The shared first-cause cell supports failure reads without locking or owner-reference increments.
//! Failure submission still calls coordinator access before broadcasting notifications.
//! This module supplies notification mechanisms; the shared runtime retains deployment lifecycle policy.

use boomerang_runtime::{
    error::ExecutionError,
    execution::failure::{FailureSignal, WaitRegistration, WakeToken},
};
use std::{
    sync::{Arc, OnceLock},
    time::Instant,
};

mod notification;
mod wake;
use notification::Notification;
pub(crate) use wake::WakeChannel;
/// Submits a worker failure candidate and returns the coordinator-selected cause while control remains available.
type FailureObserver = Box<
    dyn Fn(
            usize,
            ExecutionError,
            Option<Arc<crate::deployment::HostedFailure>>,
        ) -> Option<ExecutionError>
        + Send
        + Sync,
>;
/// Shared failure observation and independently addressed worker notifications.
struct SignalGroup {
    /// Standalone first cause, or the same immutable cell that deployment control publishes.
    failure: Arc<OnceLock<ExecutionError>>,
    /// Candidate submission installed before deployment launch; the closure retains only weak control ownership.
    observer: OnceLock<FailureObserver>,
    /// Fixed notification roster allocated during group construction.
    wakes: Vec<Notification>,
}

/// One worker's retained wake view over a shared first-failure cause.
///
/// Clones target the same worker. Each group member has exactly one notification consumer.
#[derive(Clone)]
pub struct HostedSignal {
    /// Shared first cause, optional submission authority, and complete notification roster.
    group: Arc<SignalGroup>,
    /// Index assigned by group construction; clones retain the same notification destination.
    worker: usize,
}

impl Default for HostedSignal {
    fn default() -> Self {
        Self::group(1).pop().expect("one signal")
    }
}

impl HostedSignal {
    /// Index in the roster that also owns this worker's physical deadline.
    #[cfg(feature = "manual-clock")]
    pub(crate) fn worker_index(&self) -> usize {
        self.worker
    }

    /// Allocates `workers` notification states with shared failure broadcast during setup.
    ///
    /// The returned vector contains one handle per worker, in notification-index order.
    /// Zero workers returns an empty vector.
    /// Cloning a returned handle preserves its worker index rather than creating another notification consumer.
    pub fn group(workers: usize) -> Vec<Self> {
        Self::group_with_failure(workers, Arc::new(OnceLock::new()))
    }

    /// Uses the deployment's immutable first-cause cell for direct failure observation.
    pub(crate) fn group_with_failure(
        workers: usize,
        failure: Arc<OnceLock<ExecutionError>>,
    ) -> Vec<Self> {
        let group = Arc::new(SignalGroup {
            failure,
            observer: OnceLock::new(),
            wakes: (0..workers).map(|_| Notification::default()).collect(),
        });
        (0..workers)
            .map(|worker| Self {
                group: group.clone(),
                worker,
            })
            .collect()
    }

    /// Attaches deployment failure submission once before workers launch.
    /// The closure uses weak control ownership to avoid a control-and-signal cycle.
    pub(crate) fn observe_failure(
        &self,
        observer: impl Fn(
                usize,
                ExecutionError,
                Option<Arc<crate::deployment::HostedFailure>>,
            ) -> Option<ExecutionError>
            + Send
            + Sync
            + 'static,
    ) {
        assert!(
            self.group.observer.set(Box::new(observer)).is_ok(),
            "one deployment observer"
        );
    }
    /// Submits complete native failure detail before broadcasting the selected cause.
    pub(crate) fn latch_hosted(&self, failure: crate::deployment::HostedFailure) {
        self.latch_detail(failure.runtime_error(), Some(Arc::new(failure)));
    }
    /// Publishes the selected failure to all workers after any coordinator decision.
    fn latch_detail(
        &self,
        error: ExecutionError,
        detail: Option<Arc<crate::deployment::HostedFailure>>,
    ) {
        // Deployment attachment transfers first-cause selection to the coordinator.
        // The shared cell retains only its selected result, including after native control retires.
        let selected = if let Some(authority) = self.group.observer.get() {
            authority(self.worker, error, detail).unwrap_or(error)
        } else {
            error
        };
        let _ = self.group.failure.set(selected);
        for wake in &self.group.wakes {
            wake.publish();
        }
    }

    /// Publishes coordinator-owned wake evidence without a reentrant failure request.
    /// The coordinator selects revision exhaustion directly when this operation returns false.
    pub(crate) fn publish_control(&self) -> bool {
        self.wake().publish()
    }

    /// Selects the notification channel for this worker.
    fn wake(&self) -> &Notification {
        &self.group.wakes[self.worker]
    }

    /// Checks for a wake since observation or a shared failure.
    fn ready(&self, observed: WakeToken) -> bool {
        self.wake().ready(observed) || self.failure().is_some()
    }

    /// Waits for retained publication, shared failure, or a native deadline.
    ///
    /// The caller captures `observed` before prerequisite inspection.
    /// `deadline` uses the native monotonic clock; `None` leaves the wait without a timeout.
    /// Every return requests another prerequisite check, including spurious wakes.
    pub fn wait(&self, observed: WakeToken, deadline: Option<Instant>) {
        if self.failure().is_none() {
            self.wake().wait(observed, deadline);
        }
    }
}

impl FailureSignal for HostedSignal {
    fn latch(&self, error: ExecutionError) {
        self.latch_detail(error, None);
    }
    fn failure(&self) -> Option<ExecutionError> {
        self.group.failure.get().copied()
    }

    fn token(&self) -> WakeToken {
        self.wake().token()
    }
    fn publish(&self) {
        if !self.wake().publish() {
            self.latch(ExecutionError::GenerationExhausted);
        }
    }
    fn register(&self, observed: WakeToken) -> WaitRegistration {
        if self.ready(observed) {
            WaitRegistration::Ready
        } else {
            WaitRegistration::Armed
        }
    }
    fn take_wake(&self) -> bool {
        self.wake().take()
    }
}

#[cfg(test)]
mod test;
