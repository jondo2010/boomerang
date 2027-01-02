//! Compile the controller and two actuators into one local Federate.
use boomerang::builder::{compiler::PlacementBuilder, DescriptorBound::Known, DescriptorBounds};
use boomerang::prelude::broadcast;
use boomerang_codegen::{cargo_build::CargoBuild, CodegenInput, PortableOptions};

#[path = "src/components.rs"]
mod components;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut cargo = CargoBuild::from_env()?;
    cargo.track_file("build.rs")?;
    cargo.track_file("src/components.rs")?;
    let mut graph = boomerang::ApplicationBuilder::with_bounds(
        "plant",
        DescriptorBounds {
            queue_capacity: Known(16),
            payload_bytes: Known(512),
            state_bytes: Known(256),
            scratch_bytes: Known(4096),
        },
    )?;
    let controller = graph.component::<components::Controller>("controller", ())?;
    let left = graph.component::<components::Actuator>("left", ())?;
    let right = graph.component::<components::Actuator>("right", ())?;
    graph.connections([broadcast(
        &controller.ports.command,
        &[&left.ports.command, &right.ports.command],
    )])?;
    let graph = graph.finish()?;
    let mut placement = PlacementBuilder::new(graph.topology());
    let host = placement.federate("host")?;
    let local = placement.named_enclave(&host, "local")?;
    let peer = placement.named_enclave(&host, "peer")?;
    placement.assign(&controller, &local)?;
    placement.assign(&left, &local)?;
    placement.assign(&right, &peer)?;
    let plan = placement.finish()?;
    let application = CodegenInput::from_authored(graph)?;
    let options = PortableOptions::default();
    let deployment = application.compile_deployment(&plan, cargo.target().triple(), &options)?;
    cargo
        .output_file("plant.rs")?
        .generate_federate(&deployment, &host, &mut std::io::stdout())?;
    Ok(())
}
