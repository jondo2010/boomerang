//! Deadline claims reject completed generations and remain visible at worker return.

use super::*;
use std::thread;

#[test]
fn completed_generation_cannot_expire_the_next_callback() {
    let operation = Operation::default();
    operation
        .start(WorkerPhase::Callback, Duration::from_nanos(10))
        .unwrap();
    let previous = operation.snapshot().unwrap();
    assert_eq!(operation.finish(), None);
    operation
        .start(WorkerPhase::Callback, Duration::from_nanos(100))
        .unwrap();
    assert!(!operation.expire(previous));
    let current = operation.snapshot().unwrap();
    assert_eq!(current.deadline, Duration::from_nanos(100));
    assert!(operation.expire(current));
    assert_eq!(operation.finish(), Some(WorkerPhase::Callback));
    assert!(operation.snapshot().is_none());
}

#[test]
fn expiry_claim_survives_until_worker_acknowledgement() {
    let operation = Arc::new(Operation::default());
    operation
        .start(WorkerPhase::Cleanup, Duration::MAX)
        .unwrap();
    let snapshot = operation.snapshot().unwrap();
    assert_eq!(snapshot.deadline, Duration::MAX);
    let supervisor = operation.clone();
    assert!(thread::spawn(move || supervisor.expire(snapshot))
        .join()
        .unwrap());
    assert_eq!(operation.finish(), Some(WorkerPhase::Cleanup));
    assert_eq!(operation.finish(), None);
}

#[test]
fn exhausted_generations_never_reuse_an_old_deadline_identity() {
    let operation = Operation::default();
    operation.state.store(!(GENERATION - 1), Ordering::Relaxed);
    assert_eq!(
        operation.start(WorkerPhase::Factory, Duration::ZERO),
        Err(ExecutionError::GenerationExhausted)
    );
    assert!(operation.snapshot().is_none());
}

// This coordinator interleaving requires private Operation generation changes.
#[test]
fn stale_deadline_inspection_yields_before_it_retries() {
    struct SupersedingClock {
        operation: Arc<Operation>,
        calls: std::sync::atomic::AtomicUsize,
    }
    impl crate::SupervisorClock for SupersedingClock {
        fn now(&self) -> Duration {
            if self.calls.fetch_add(1, Ordering::SeqCst) < 3 {
                self.operation.finish();
                self.operation
                    .start(WorkerPhase::Callback, Duration::ZERO)
                    .unwrap();
            }
            Duration::ZERO
        }
        fn wait_for(&self, _: Duration) -> Option<Duration> {
            None
        }
    }
    let operation = Arc::new(Operation::default());
    operation
        .start(WorkerPhase::Callback, Duration::ZERO)
        .unwrap();
    let clock = Arc::new(SupersedingClock {
        operation: operation.clone(),
        calls: std::sync::atomic::AtomicUsize::new(0),
    });
    let (control, mut service) = super::super::control::Control::new(crate::ExecutionOptions {
        deadlines: crate::Deadlines {
            callback: Some(Duration::ZERO),
            ..crate::Deadlines::default()
        },
        supervisor_clock: clock.clone(),
        ..crate::ExecutionOptions::default()
    });
    let enclave = EnclaveId::new("first");
    let report = super::super::WorkerReport::default();
    let mut worker =
        super::super::control::WorkerRecord::new(report, true, crossbeam_channel::bounded(1).0);
    worker.operation = Some(operation);
    service.workers.insert(enclave, worker);
    service
        .initialize(boomerang_runtime::time::ExecutionEpoch(0), vec![enclave])
        .unwrap();
    service.turn();
    assert_eq!(
        clock.calls.load(Ordering::SeqCst),
        1,
        "deadline retries must yield to queued lifecycle operations"
    );
    assert!(control.failure().is_none());
}
