//! Native execution policy shared by the controller and sensor.
#![deny(clippy::missing_docs_in_private_items)]

use boomerang_hosted::{federated::PreparedFederate, FederateRunner};
use boomerang_runtime::{
    execution::setup::{ExecutionProfile, Pacing},
    time::ExecutionEpoch,
};

/// Give both vehicle members the same native pacing policy.
pub fn profile() -> ExecutionProfile {
    ExecutionProfile {
        epoch: ExecutionEpoch(1),
        pacing: Pacing::Native,
        physical_mapping: true,
        allow_execute_late: false,
    }
}

/// Run a prepared member until the coordinator acknowledges all cleanup.
pub fn run(parts: impl PreparedFederate) -> Result<(), Box<dyn std::error::Error>> {
    let address = std::env::args()
        .nth(1)
        .ok_or("expected an RTI address")?
        .parse()?;
    let report = FederateRunner::default().run(parts, address);
    if let Some(failure) = report.failure {
        return Err(failure.into());
    }
    assert!(report.shutdown_acknowledged);
    assert!(report.enclaves.values().all(|row| row.is_graceful()));
    println!("stopped at {:?}", report.stop_tag.unwrap());
    Ok(())
}
