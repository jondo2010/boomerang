//! Run four independent reactions in one hosted Enclave.
#![deny(clippy::missing_docs_in_private_items)]

use boomerang_hosted::{DeploymentRunner, ExecutionOptions, NativeClock, NativeLeaseStorage};
use boomerang_runtime::{
    execution::{
        deployment::PrepareDeployment,
        setup::{ExecutionProfile, Pacing},
    },
    time::ExecutionEpoch,
};

mod components;
#[cfg(test)]
mod tests;

/// Compiler output for the fanout Enclave.
#[allow(
    dead_code,
    irrefutable_let_patterns,
    clippy::missing_docs_in_private_items
)]
mod generated {
    include!(concat!(env!("OUT_DIR"), "/fanout.rs"));
}

/// Reads the optional worker limit and runs the generated deployment.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let worker_limit = args.next().map_or(Ok(4), |arg| arg.parse::<u32>())?;
    if worker_limit == 0 || args.next().is_some() {
        return Err("expected one positive worker limit".into());
    }
    run(worker_limit)
}

/// Runs the same compiled Enclave at the selected worker limit.
fn run(worker_limit: u32) -> Result<(), Box<dyn std::error::Error>> {
    let epoch = ExecutionEpoch(1);
    let profile = ExecutionProfile {
        epoch,
        pacing: Pacing::Logical,
        physical_mapping: true,
        allow_execute_late: false,
    };
    // The generated parts take a lease policy. This Enclave connects its ports directly.
    let parts = generated::DeploymentParts::<NativeLeaseStorage<1>>::prepare(profile)?;
    let mut deployment = DeploymentRunner::new(ExecutionOptions::default());
    let _inputs = deployment.add_prepared_parallel_enclave(
        parts.fanout,
        NativeClock::new().bind(epoch),
        worker_limit,
    )?;

    let report = deployment.run();
    if let Some(failure) = report.failure {
        return Err(failure.as_ref().clone().into());
    }
    for (enclave, worker) in report.workers {
        let enclave = enclave.as_str();
        if !worker.joined || !worker.execution.is_graceful() {
            return Err(format!("incomplete shutdown for {enclave}: {worker:?}").into());
        }
        println!("joined {enclave}: Graceful");
    }
    Ok(())
}
