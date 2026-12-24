//! Two independent Enclaves retain a zero-capacity lease policy without allocating any source backing.
use crate::generated;
use boomerang_hosted::{DeploymentRunner, ExecutionOptions, NativeClock, NativeLeaseStorage};
use boomerang_runtime::execution::deployment::PrepareDeployment;
use boomerang_runtime::{
    execution::setup::{ExecutionProfile, Pacing},
    sched::{lifecycle::IdlePolicy, machine::Terminal},
    time::ExecutionEpoch,
};
pub fn trace() {
    let profile = ExecutionProfile {
        epoch: ExecutionEpoch(73),
        pacing: Pacing::Logical,
        physical_mapping: true,
        allow_execute_late: false,
    };
    let initial_factories = crate::FACTORIES.load(std::sync::atomic::Ordering::SeqCst);
    let mut rejected = DeploymentRunner::new(ExecutionOptions::default());
    let partial = generated::DeploymentParts::<NativeLeaseStorage<0>>::prepare(profile).unwrap();
    rejected
        .add_prepared_enclave(partial.sink, NativeClock::new(profile.epoch))
        .unwrap();
    let complete = generated::DeploymentParts::<NativeLeaseStorage<0>>::prepare(profile).unwrap();
    assert!(rejected
        .add_prepared_deployment(complete, NativeClock::new(profile.epoch))
        .is_err());
    let failed = rejected.run();
    assert!(failed.failure.is_some(), "{failed:?}");
    assert!(failed.workers.values().all(|worker| !worker.joined));
    assert_eq!(
        crate::FACTORIES.load(std::sync::atomic::Ordering::SeqCst),
        initial_factories
    );

    let parts = generated::DeploymentParts::<NativeLeaseStorage<0>>::prepare(profile).unwrap();
    let clock = NativeClock::new(profile.epoch);
    let mut runner = DeploymentRunner::new(ExecutionOptions {
        idle: IdlePolicy::StopWhenIdle,
        ..Default::default()
    });
    runner.add_prepared_deployment(parts, clock).unwrap();
    let report = runner.run();
    assert!(report.failure.is_none(), "{report:?}");
    assert_eq!(report.workers.len(), 2);
    assert!(
        report.workers.values().all(|worker| worker.joined
            && worker.execution.cleanup_complete
            && worker.execution.terminal == Some(Terminal::Idle)),
        "{report:?}"
    );
    println!("MULTI_OK route_less joined=2 lease_capacity=0");
}
#[cfg(test)]
mod tests {
    #[test]
    fn independent_enclaves_need_no_route_backing() {
        super::trace();
    }
}
