//! Public bounded-inbox acceptance and worker validation ordering.
use super::*;
use crate::test_support::{InputBody, InputDefinition};
use boomerang_runtime::{
    execution::failure::FailureSignal,
    storage::{inline_table, PayloadPool, Slot},
};
use std::sync::Mutex;

#[test]
fn inbox_acceptance_precedes_worker_validation_failure() {
    let mut runner = DeploymentRunner::new(ExecutionOptions::default());
    let inputs = runner
        .add_with_resources::<InputDefinition, _>(
            images::profile(),
            clock(),
            |epoch| PayloadPool::new(epoch, inline_table(2, |_| Slot::default())?),
            |_, pool| {
                Ok(InputBody {
                    pool,
                    seen: Arc::new(Mutex::new(Vec::new())),
                })
            },
        )
        .unwrap();
    let mut execution = super::launch(runner);
    let limit = Instant::now() + Duration::from_secs(5);
    let mut sender = loop {
        if let Some(sender) = inputs.get() {
            break sender;
        }
        assert!(Instant::now() < limit, "startup did not publish inputs");
        std::thread::yield_now();
    };
    let signal = inputs.signal().unwrap();
    let captured = sender.reserve(ActionIndex::new(0)).unwrap();
    let result = captured.publish(
        boomerang_runtime::time::ClockSample {
            epoch: ExecutionEpoch(999),
            elapsed: Duration::ZERO,
        },
        55,
    );
    assert!(
        result.is_ok(),
        "publication performed destination validation instead of inbox acceptance"
    );
    let limit = std::time::Instant::now() + Duration::from_secs(5);
    while matches!(execution.observer().status(), TerminalStatus::Pending) {
        assert!(
            std::time::Instant::now() < limit,
            "worker did not report invalid queued input"
        );
        std::thread::yield_now();
    }
    assert_eq!(signal.failure(), Some(ExecutionError::StaleIdentity));
    assert!(execution.join().failure.is_some());
}
