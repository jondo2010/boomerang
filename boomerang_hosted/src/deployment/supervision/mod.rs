//! Optional native deadlines around authored factory, callback, and cleanup operations.
//!
//! Each Enclave worker owns a [`WorkerActivity`] that records its current phase in a local cell.
//! Callback entry and return never acquire deployment control.
//! With deadlines disabled, these operations access no shared deadline state or supervision clock.
//! Setup allocates one [`Operation`] per worker only when the deployment enables deadline monitoring.
//! The worker publishes that record through atomics; the exclusive coordinator inspects the fixed roster.
//!
//! # Deadline publication and expiry
//!
//! Starting a monitored operation publishes a fresh generation after its atomic deadline fields.
//! Finishing invalidates that generation before another operation changes those fields.
//! A deadline snapshot is tentative: the supervisor must claim its exact generation before it reports expiry.
//! This claim prevents a stale snapshot from failing a completed operation or its successor.
//! All snapshot fields are atomic; no unprotected Rust value participates in this protocol.
//! If expiry wins the claim, the worker also reports that expiry before it leaves the monitored boundary.
//! Both reports use the shared coordinator's existing first-failure selection.
//!
//! A bounded channel wakes the coordinator after a monitored operation starts or its external clock advances.
//! One queued request covers every deadline published before the next inspection.
//! Requests published during inspection remain queued for the subsequent receive.
//! The channel library owns sleeper registration and native wakeup synchronization.
//! Completion invalidates the old deadline without an extra notification.
//! An obsolete timeout only causes another inspection.
//! The execution owner retires coordination only after every retained worker joins.
//! Expiry never kills a worker or proves cleanup or joining.

use super::{
    control::Control,
    report::{FailureCause, HostedFailure, WorkerPhase},
};

use boomerang_runtime::error::ExecutionError;
use boomerang_runtime_types::image::EnclaveId;
use std::{
    cell::Cell,
    sync::{
        atomic::{AtomicU32, AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};

/// Low bits identify the monitored operation; zero marks an inactive record.
const KIND: u64 = 3;
/// Supervisor claim retained until the worker acknowledges expiry.
const EXPIRED: u64 = 4;
/// Distance between operation generations; the low three bits retain kind and claim state.
const GENERATION: u64 = 8;

/// Atomic deadline record with one worker publisher and one coordinator claimant.
#[derive(Default)]
pub(super) struct Operation {
    /// Generation, monitored operation kind, and optional expiry claim.
    state: AtomicU64,
    /// Absolute supervision deadline, split to preserve the full `Duration` domain.
    seconds: AtomicU64,
    /// Subsecond part of the absolute supervision deadline; always less than one billion.
    nanos: AtomicU32,
}

/// Tentative deadline snapshot; only a successful generation claim establishes expiry.
#[derive(Clone, Copy)]
pub(in crate::deployment) struct Snapshot {
    /// Exact operation generation and kind observed before reading its deadline fields.
    pub state: u64,
    /// Absolute deadline in the injected supervisor clock's domain.
    pub deadline: Duration,
}

/// Decodes only active monitored kinds; other states have no authored deadline.
pub(in crate::deployment) fn phase(state: u64) -> Option<WorkerPhase> {
    match state & KIND {
        1 => Some(WorkerPhase::Factory),
        2 => Some(WorkerPhase::Callback),
        3 => Some(WorkerPhase::Cleanup),
        _ => None,
    }
}

impl Operation {
    /// Publishes a deadline after the worker invalidates its previous operation.
    fn start(&self, phase: WorkerPhase, deadline: Duration) -> Result<(), ExecutionError> {
        let kind = match phase {
            WorkerPhase::Factory => 1,
            WorkerPhase::Callback => 2,
            WorkerPhase::Cleanup => 3,
            _ => unreachable!("only authored operations have deadlines"),
        };
        let generation = (self.state.load(Ordering::Relaxed) & !(GENERATION - 1))
            .checked_add(GENERATION)
            .ok_or(ExecutionError::GenerationExhausted)?;
        self.seconds.store(deadline.as_secs(), Ordering::Relaxed);
        self.nanos.store(deadline.subsec_nanos(), Ordering::Relaxed);
        self.state.store(generation | kind, Ordering::Release);
        Ok(())
    }

    /// Invalidates the active generation and returns an expiry that already won its claim.
    fn finish(&self) -> Option<WorkerPhase> {
        if self.state.load(Ordering::Relaxed) & KIND == 0 {
            return None;
        }
        let previous = self.state.fetch_and(!(GENERATION - 1), Ordering::AcqRel);
        (previous & EXPIRED != 0).then(|| phase(previous).expect("claimed active operation"))
    }

    /// Reads a tentative deadline; callers validate its generation before enforcing expiry.
    pub fn snapshot(&self) -> Option<Snapshot> {
        let state = self.state.load(Ordering::Acquire);
        if phase(state).is_none() || state & EXPIRED != 0 {
            return None;
        }
        Some(Snapshot {
            state,
            deadline: Duration::new(
                self.seconds.load(Ordering::Relaxed),
                self.nanos.load(Ordering::Relaxed),
            ),
        })
    }

    /// Claims only the exact active generation represented by this snapshot.
    pub fn expire(&self, snapshot: Snapshot) -> bool {
        self.state
            .compare_exchange(
                snapshot.state,
                snapshot.state | EXPIRED,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    }
}

/// One worker's local diagnostic phase and optional shared deadline publisher.
pub(super) struct WorkerActivity<'a> {
    /// Deployment command endpoints, borrowed for cold milestones and selected failures.
    control: &'a Control,
    /// Enclave identity attached to native failures and cold ownership milestones.
    enclave: EnclaveId<'static>,
    /// Current native operation, retained locally even when supervision is disabled.
    phase: Cell<WorkerPhase>,
    /// Setup-acquired deadline record; `None` makes callback tracking entirely worker-local.
    operation: Option<Arc<Operation>>,
}

impl<'a> WorkerActivity<'a> {
    /// Acquires the optional worker deadline record once before application preparation.
    pub fn new(control: &'a Control, enclave: EnclaveId<'static>) -> Self {
        let operation = control
            .metadata
            .get()
            .expect("installed member roster")
            .members[&enclave]
            .1
            .clone();
        Self {
            control,
            enclave,
            phase: Cell::new(WorkerPhase::Preflight),
            operation,
        }
    }

    /// Returns local phase evidence for the outer worker unwind boundary.
    pub fn current(&self) -> WorkerPhase {
        self.phase.get()
    }

    /// Tracks a local boundary and publishes a deadline only when its configured duration exists.
    pub fn enter(&self, phase: WorkerPhase) {
        self.phase.set(phase);
        let Some(operation) = &self.operation else {
            return;
        };
        if let Some(expired) = operation.finish() {
            self.expired(expired);
        }
        let Some(duration) = self.control.options.deadlines.duration(phase) else {
            return;
        };
        let result = self
            .control
            .options
            .supervisor_clock
            .now()
            .checked_add(duration)
            .ok_or(ExecutionError::Timing)
            .and_then(|deadline| operation.start(phase, deadline));
        if let Err(error) = result {
            self.control.fail(HostedFailure {
                enclave: Some(self.enclave),
                operation: phase,
                cause: FailureCause::Runtime(error),
            });
        } else {
            self.control.wake.publish();
        }
    }

    /// Publishes a cold startup, parking, cleanup, or exit milestone in addition to local phase tracking.
    pub fn stage(&self, phase: WorkerPhase) {
        self.enter(phase);
        self.control.phase(self.enclave, phase);
    }

    /// Reports an expiry claim before the worker leaves that monitored boundary.
    fn expired(&self, phase: WorkerPhase) {
        self.control.fail(HostedFailure {
            enclave: Some(self.enclave),
            operation: phase,
            cause: FailureCause::Deadline,
        });
    }
}

#[cfg(test)]
mod test;
