//! Build-time topology for four independent Computation instances.
#![deny(clippy::missing_docs_in_private_items)]

use crate::components::{Computation, Destination, Source};
use boomerang::prelude::*;

/// Connect all four workers to the source and the destination.
pub(super) fn assemble(topology: &mut TopologyBuilder) -> Result<(), Box<dyn std::error::Error>> {
    let source = topology.component::<Source>("fanout", ())?;
    let destination = topology.component::<Destination>("destination", ())?;
    let workers = ["compute-1", "compute-2", "compute-3", "compute-4"];
    for (name, input) in workers.into_iter().zip([
        &destination.ports.first,
        &destination.ports.second,
        &destination.ports.third,
        &destination.ports.fourth,
    ]) {
        let worker = topology.component::<Computation>(name, ())?;
        topology.connect(&source.ports.sample, &worker.ports.input)?;
        topology.connect(&worker.ports.output, input)?;
    }
    Ok(())
}
