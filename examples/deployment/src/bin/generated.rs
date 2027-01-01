//! Run the generated local placement with one native worker per Enclave.
use boomerang_util::runner::Runner;

/// Compiler output shared by platform adapters. Inclusion starts no execution.
// Generated APIs include optional entrypoints and a one-variant payload projection for Source.
#[allow(dead_code, irrefutable_let_patterns)]
mod generated {
    include!(concat!(env!("OUT_DIR"), "/local.rs"));
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    Runner::from_cli().run_generated::<generated::HostedParts>()?;
    Ok(())
}
