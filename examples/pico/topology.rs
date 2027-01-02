//! Build-time topology and component selection for the Pico deployment.
#![deny(clippy::missing_docs_in_private_items)]
use crate::components::{Sink, Source};
use boomerang_builder::compiler::*;
use boomerang_codegen::*;

/// Compiles one local deployment with a separate Sink Enclave in dual-core mode.
pub(super) fn compilation(
    target: TargetContext,
    dual: bool,
) -> Result<Compilation, Box<dyn std::error::Error>> {
    use boomerang::builder::{DescriptorBound::Known, DescriptorBounds};
    let mut topology = boomerang::ApplicationBuilder::with_bounds(
        "pico",
        DescriptorBounds {
            queue_capacity: Known(16),
            payload_bytes: Known(2048),
            state_bytes: Known(256),
            scratch_bytes: Known(16384),
        },
    )?;
    let source = topology.component::<Source>("source", ())?;
    let sink = topology.component::<Sink>("sink", ())?;
    topology.connect(&source.ports.output, &sink.ports.input)?;
    let graph = topology.finish()?;
    let mut placement = PlacementBuilder::new(graph.topology());
    let local = placement.federate("local")?;
    let source_enclave = placement.named_enclave(&local, "source")?;
    placement.assign(&source, &source_enclave)?;
    if dual {
        let destination = placement.named_enclave(&local, "sink")?;
        placement.assign(&sink, &destination)?;
    } else {
        placement.assign(&sink, &source_enclave)?;
    }
    let plan = placement.finish()?;
    Ok(Compilation::local_application(
        CodegenInput::from_authored(graph)?,
        plan,
        target,
    )?)
}
