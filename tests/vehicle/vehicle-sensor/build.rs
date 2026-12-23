//! Generate the vehicle sensor from the shared deployment.
use boomerang_codegen::{cargo_build::CargoBuild, PortableOptions};
use vehicle_topology::COMMAND_DELAY;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cargo = CargoBuild::from_env()?;
    let v = vehicle_topology::deployment(cargo.target().triple(), COMMAND_DELAY)?;
    let options = PortableOptions::default();
    let network = v
        .application
        .compile_deployment(&v.plan, cargo.target().triple(), &options)?;
    cargo.output_file("sensor.rs")?.generate_hosted_federate(
        &network,
        &v.sensor,
        &mut std::io::stdout(),
    )?;
    Ok(())
}
