//! Build the typed snake topology before assigning its workers.
use boomerang::{
    builder::{DescriptorBound::Known, DescriptorBounds},
    prelude::*,
};
use boomerang_builder::compiler::PlacementBuilder;
use boomerang_codegen::{cargo_build::CargoBuild, CodegenInput, PortableOptions};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut cargo = CargoBuild::from_env()?;
    cargo.track_file("build.rs")?;

    let mut app = ApplicationBuilder::immediate("application/keyboard/snake")?;
    let keyboard = app.component_with_bounds::<snake_keyboard::keyboard::Keyboard>(
        "keyboard",
        (),
        DescriptorBounds {
            queue_capacity: Known(1024),
            payload_bytes: Known(32768),
            state_bytes: Known(1024),
            scratch_bytes: Known(1024),
        },
    )?;
    let peer = app.component_with_bounds::<snake_game::game::SnakeState>(
        "snake",
        (),
        DescriptorBounds {
            queue_capacity: Known(1024),
            payload_bytes: Known(32768),
            state_bytes: Known(16384),
            scratch_bytes: Known(16384),
        },
    )?;
    app.connections([
        connect(&keyboard.ports.key, &peer.ports.key),
        connect(&keyboard.ports.ready, &peer.ports.ready),
    ])?;
    let topology = app.finish()?;
    let mut placement = PlacementBuilder::new(topology.topology());
    let host = placement.federate("host")?;
    let input = placement.named_enclave(&host, "keyboard")?;
    let destination = placement.named_enclave(&host, "snake")?;
    placement.assign(&keyboard, &input)?;
    placement.assign(&peer, &destination)?;
    let plan = placement.finish()?;

    let application = CodegenInput::from_authored(topology)?;
    let options = PortableOptions::default();
    let deployment = application.compile_deployment(&plan, cargo.target().triple(), &options)?;
    cargo.output_file("boomerang.rs")?.generate_federate(
        &deployment,
        &host,
        &mut std::io::stdout(),
    )?;
    Ok(())
}
