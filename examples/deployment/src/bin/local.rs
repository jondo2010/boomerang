//! A finite Source/Sink application on the hosted runtime.
//!
//! `build.rs` generates portable deployment parts from the shared application topology.
//! This executable selects native clocks, lease storage, and one worker per Enclave.
//! The calling thread coordinates startup, deployment shutdown, and worker joins.
//! Source emits five values at 250 ms intervals. Sink prints each value and requests graceful shutdown.
//!
//! Run `cargo run -p deployment --bin local` from the repository root.

use boomerang_hosted::{DeploymentRunner, ExecutionOptions, NativeClock, NativeLeaseStorage};
use boomerang_runtime::execution::deployment::PrepareDeployment;
use boomerang_runtime::{
    execution::setup::{ExecutionProfile, Pacing},
    time::ExecutionEpoch,
};

/// Compiler output shared by platform adapters. Inclusion starts no execution.
// Generated APIs include optional entrypoints and a one-variant payload projection for Source.
#[allow(dead_code, irrefutable_let_patterns)]
mod generated {
    include!(concat!(env!("OUT_DIR"), "/local.rs"));
}

/// Native route storage with the same capacity as the compiler-selected payload slots.
type Leases = NativeLeaseStorage<8>;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let epoch = ExecutionEpoch(1);
    let profile = ExecutionProfile {
        epoch,
        pacing: Pacing::Native,
        physical_mapping: true,
        allow_execute_late: false,
    };
    let clock = NativeClock::new(epoch);
    let parts = generated::DeploymentParts::<Leases>::prepare(profile)?;
    let mut deployment = DeploymentRunner::new(ExecutionOptions::default());

    let _inputs = deployment.add_prepared_deployment(parts, clock)?;

    // This call returns after every worker exits and the caller verifies each join.
    let report = deployment.run();
    if let Some(failure) = report.failure {
        return Err(failure.as_ref().clone().into());
    }
    for (enclave, worker) in report.workers {
        if !worker.joined {
            return Err(format!("worker did not join: {}", enclave.as_str()).into());
        }
        deployment::report_enclave(enclave.as_str(), &worker.execution)?;
    }
    Ok(())
}
