//! Shared command-line options and reactor implementations for the deployment example.
#![deny(clippy::missing_docs_in_private_items)]

pub mod cli;
pub mod components;

/// Check local cleanup and show the direct effects committed by this Enclave.
pub fn report_enclave(
    name: &str,
    execution: &boomerang_hosted::EnclaveReport,
) -> Result<(), Box<dyn std::error::Error>> {
    if !execution.is_graceful() {
        return Err(format!("incomplete shutdown for {name}: {execution:?}").into());
    }
    let commitments: u64 = execution
        .effects
        .values()
        .map(|effect| effect.commitments)
        .sum();
    println!("{name}: Graceful ({commitments} committed effects)");
    Ok(())
}
