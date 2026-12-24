//! Compile the test binaries in this package's OUT_DIR from the same application sources.
use boomerang_codegen::{cargo_build::CargoBuild, PortableOptions};
use vehicle_topology::COMMAND_DELAY;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cargo = CargoBuild::from_env()?;
    let v = vehicle_topology::deployment(cargo.target().triple(), COMMAND_DELAY)?;
    let options = PortableOptions::default();
    let network = v
        .application
        .compile_deployment(&v.plan, cargo.target().triple(), &options)?;
    let mut stdout = std::io::stdout();
    cargo
        .output_file("controller.rs")?
        .generate_hosted_federate(&network, &v.controller, &mut stdout)?;
    cargo
        .output_file("sensor.rs")?
        .generate_hosted_federate(&network, &v.sensor, &mut stdout)?;
    cargo
        .output_file("rti.rs")?
        .generate_coordination(&network, &mut stdout)?;

    // Only the admission test uses a sensor with a conflicting delay.
    let other = vehicle_topology::deployment(cargo.target().triple(), COMMAND_DELAY * 2)?;
    let incompatible =
        other
            .application
            .compile_deployment(&other.plan, cargo.target().triple(), &options)?;
    cargo
        .output_file("incompatible.rs")?
        .generate_hosted_federate(&incompatible, &other.sensor, &mut stdout)?;
    Ok(())
}
