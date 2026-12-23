//! Shared wiring for live execution and generated placements.
use crate::components::{Sink, Source};
use boomerang::{prelude::*, topology::ComponentHandle};

/// Return the same handles for placement or final state inspection.
pub fn assemble(
    topology: &mut TopologyBuilder,
) -> Result<(ComponentHandle<Source>, ComponentHandle<Sink>), Box<dyn std::error::Error>> {
    let source = topology.component::<Source>("source", ())?;
    let sink = topology.component::<Sink>("sink", ())?;
    topology.connect(&source.ports.output, &sink.ports.input)?;
    Ok((source, sink))
}
