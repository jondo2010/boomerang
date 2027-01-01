//! Generate portable deployment parts for the fanout topology.
#![deny(clippy::missing_docs_in_private_items)]

use boomerang::builder::{compiler::PlacementBuilder, DescriptorBound::Known, DescriptorBounds};
use boomerang_codegen::{cargo_build::CargoBuild, PortableOptions};

#[path = "src/components.rs"]
mod components;
mod topology;

/// Compiles the topology with per-Enclave lane inference.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut cargo = CargoBuild::from_env()?;
    for file in ["build.rs", "src/components.rs", "topology.rs"] {
        cargo.track_file(file)?;
    }

    let bounds = DescriptorBounds {
        queue_capacity: Known(8),
        payload_bytes: Known(256),
        state_bytes: Known(64),
        scratch_bytes: Known(4096),
    };
    let mut topology = boomerang::ApplicationBuilder::with_bounds("parallel-fanout", bounds)?;
    topology::assemble(&mut topology)?;
    let graph = topology.finish()?;
    let mut placement = PlacementBuilder::new(graph.topology());
    let host = placement.federate("host")?;
    let enclave = placement.named_enclave(&host, "fanout")?;
    placement.default_destination(&enclave)?;
    let plan = placement.finish()?;
    let application = boomerang_codegen::CodegenInput::from_authored(graph)?;
    let options = PortableOptions {
        infer_parallel_lanes: true,
        ..PortableOptions::default()
    };
    let deployment = application.compile_deployment(&plan, cargo.target().triple(), &options)?;
    cargo.output_file("fanout.rs")?.generate_federate(
        &deployment,
        &host,
        &mut std::io::stdout(),
    )?;
    Ok(())
}
