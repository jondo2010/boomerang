// Run the deployment example directly with its build script's component definitions.
use boomerang::{prelude::*, topology::ComponentHandle};
use boomerang_util::runner::Runner;

#[path = "../../examples/deployment/src/components.rs"]
mod components;
#[path = "../../examples/deployment/topology.rs"]
mod topology;

fn build(
) -> Result<(ConfiguredGraph, ComponentHandle<components::Source>), Box<dyn std::error::Error>> {
    let mut graph = TopologyBuilder::new("source-sink")?;
    let (source, _) = topology::assemble(&mut graph)?;
    Ok((graph.finish()?, source))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (graph, source) = build()?;
    Runner::from_cli().dispatch(graph, |mut run| {
        let state = run.take_state::<components::Source>(&source).unwrap();
        println!("Next source value: {}", state.next);
        Ok(())
    })?;
    Ok(())
}
