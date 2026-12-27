//! Exercise compiler-sized parallel registration through the hosted runner.
#![cfg(feature = "batch-case")]
#![deny(clippy::missing_docs_in_private_items)]

include!("support/invocation.rs");

/// Compiler output for two reactor instances in one Enclave.
#[allow(dead_code)]
mod generated {
    include!(concat!(env!("OUT_DIR"), "/boomerang.rs"));
}

/// Caps an oversized worker request and runs both independent startup bodies.
#[test]
fn generated_capacities_dispatch_independent_reactions() {
    use boomerang_hosted::{DeploymentRunner, ExecutionOptions, NativeClock, NativeLeaseStorage};
    use boomerang_runtime::{
        execution::{
            deployment::PrepareDeployment,
            setup::{ExecutionProfile, Pacing},
        },
        sched::lifecycle::IdlePolicy,
        time::ExecutionEpoch,
    };

    let starts = CONCURRENT_STARTS.get_or_init(|| AtomicU32::new(0));
    let epoch = ExecutionEpoch(1);
    let parts = generated::DeploymentParts::<NativeLeaseStorage<1>>::prepare(ExecutionProfile {
        epoch,
        pacing: Pacing::Logical,
        physical_mapping: false,
        allow_execute_late: false,
    })
    .unwrap();
    let mut runner = DeploymentRunner::new(ExecutionOptions {
        idle: IdlePolicy::StopWhenIdle,
        ..ExecutionOptions::default()
    });
    runner
        .add_prepared_parallel_enclave(parts.first, NativeClock::new().bind(epoch), u32::MAX)
        .unwrap();
    let report = runner.run();
    assert_eq!(report.failure, None);
    assert_eq!(starts.load(Ordering::Acquire), 2);
    assert!(report.workers.values().all(|worker| worker.joined));
}
