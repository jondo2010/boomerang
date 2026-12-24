// Run the deployment example directly with its build script's component definitions.
use boomerang::runtime::Run;
use boomerang::{prelude::*, topology::ComponentHandle};
use boomerang_util::runner::Runner;

#[path = "../../examples/deployment/src/components.rs"]
mod components;
#[path = "../../examples/deployment/topology.rs"]
mod topology;

fn execute(
    runner: Runner,
) -> Result<(Run, ComponentHandle<components::Source>), Box<dyn std::error::Error>> {
    let mut graph = TopologyBuilder::new("source-sink")?;
    let (source, _) = topology::assemble(&mut graph)?;
    Ok((runner.run(graph.finish()?)?, source))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (mut run, source) = execute(Runner::from_cli())?;
    let state = run.take_state::<components::Source>(&source).unwrap();
    println!("Next source value: {}", state.next);
    Ok(())
}
