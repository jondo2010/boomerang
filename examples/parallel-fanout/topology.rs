//! Build-time topology for four independent Computation instances.
#![deny(clippy::missing_docs_in_private_items)]

use crate::components::{Destination, Fanout, Source};
use boomerang::prelude::*;

/// Connect all four workers to the source and the destination.
pub(super) fn assemble(
    topology: &mut ApplicationBuilder<Immediate>,
) -> Result<(), Box<dyn std::error::Error>> {
    let source = topology.component::<Source>("source", ())?;
    let destination = topology.component::<Destination>("destination", ())?;
    let fanout = topology.component::<Fanout>("fanout", ())?;
    let inputs = &destination.ports;
    topology.connections([
        connect(&source.ports.sample, &fanout.ports.sample),
        connect(
            &fanout.ports.results,
            &[&inputs.first, &inputs.second, &inputs.third, &inputs.fourth],
        ),
    ])?;
    Ok(())
}
