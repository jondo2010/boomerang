//! Run the same graph in one implicit Enclave.
use boomerang_hosted::{DeploymentRunner, ExecutionOptions, NativeClock, NativeLeaseStorage};
use boomerang_runtime::{
    execution::{
        deployment::PrepareDeployment,
        setup::{ExecutionProfile, Pacing},
    },
    time::ExecutionEpoch,
};

#[allow(dead_code, irrefutable_let_patterns)]
mod generated {
    include!(concat!(env!("OUT_DIR"), "/shared.rs"));
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let epoch = ExecutionEpoch(1);
    let parts = generated::DeploymentParts::<NativeLeaseStorage<8>>::prepare(ExecutionProfile {
        epoch,
        pacing: Pacing::Logical,
        physical_mapping: true,
        allow_execute_late: false,
    })?;
    let mut runner = DeploymentRunner::new(ExecutionOptions::default());
    let _inputs = runner.add_prepared_deployment(parts, NativeClock::new())?;
    let report = runner.run().check_completion()?;
    assert_eq!(report.workers.len(), 1);
    for (id, worker) in report.workers {
        let count: u64 = worker
            .execution
            .effects
            .values()
            .map(|effect| effect.commitments)
            .sum();
        println!("{}: Graceful ({count} committed effects)", id.as_str());
    }
    Ok(())
}
