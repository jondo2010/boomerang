//! Shared host metadata. Each participant compiles its own deployment.
#![deny(clippy::missing_docs_in_private_items)]

use boomerang::{
    builder::{DescriptorBound::Known, DescriptorBounds},
    prelude::*,
};
use boomerang_builder::compiler::{
    DeploymentBuilder, DeploymentPlan, FederateHandle, TargetTriple,
};
use boomerang_codegen::Application;

#[path = "../../vehicle-controller/src/reactor.rs"]
mod control;
#[path = "../../vehicle-sensor/src/reactor.rs"]
mod sensing;

/// The controller, sensor and RTI share the same route delay.
pub const COMMAND_DELAY: time::Duration = time::Duration::milliseconds(1);

/// Application and member handles shared by the participant builds.
pub struct Vehicle {
    /// Registered vehicle components.
    pub application: Application,
    /// Validated placement and target overrides.
    pub plan: DeploymentPlan,
    /// Controller artifact selector.
    pub controller: FederateHandle,
    /// Sensor artifact selector.
    pub sensor: FederateHandle,
}

/// Resolve both participant targets from the deployment settings.
pub fn deployment(
    target: &TargetTriple,
    delay: time::Duration,
) -> Result<Vehicle, Box<dyn std::error::Error>> {
    let host =
        TargetTriple::new(option_env!("NATIVE_VEHICLE_HOST_TARGET").unwrap_or(target.as_str()))?;
    let sensor =
        TargetTriple::new(option_env!("NATIVE_VEHICLE_SENSOR_TARGET").unwrap_or(target.as_str()))?;
    vehicle(&host, &sensor, delay)
}

/// Connect the controller to the sensor with a logical delay.
fn vehicle(
    controller_target: &TargetTriple,
    sensor_target: &TargetTriple,
    delay: time::Duration,
) -> Result<Vehicle, Box<dyn std::error::Error>> {
    let mut topology = TopologyBuilder::new("vehicle")?;
    let control = topology.component_with_bounds::<control::Controller>(
        "controller",
        (),
        DescriptorBounds {
            queue_capacity: Known(16),
            payload_bytes: Known(1024),
            state_bytes: Known(512),
            scratch_bytes: Known(256),
        },
    )?;
    let sensing = topology.component_with_bounds::<sensing::Sensor>(
        "sensor",
        (),
        DescriptorBounds {
            queue_capacity: Known(8),
            payload_bytes: Known(512),
            state_bytes: Known(256),
            scratch_bytes: Known(128),
        },
    )?;
    topology.connect_after(
        &control.ports.command,
        &sensing.ports.command,
        delay.try_into()?,
    )?;
    let topology = topology.finish()?;
    let mut placement = DeploymentBuilder::new(topology.topology());
    let controller = placement.federate("controller")?;
    let sensor = placement.federate("sensor")?;
    placement.assign(&control, &controller)?;
    placement.assign(&sensing, &sensor)?;
    placement.target(&controller, controller_target.clone())?;
    placement.target(&sensor, sensor_target.clone())?;
    let plan = placement.finish()?;
    Ok(Vehicle {
        application: Application::from_authored(topology)?,
        plan,
        controller,
        sensor,
    })
}

/// Each member checks its own target even when the other member has a different architecture.
#[test]
fn heterogeneous_member_targets() {
    use boomerang_codegen::{PortableOptions, TargetContext};
    let host = TargetContext::new("x86_64-unknown-linux-gnu").unwrap();
    let device = TargetContext::new("aarch64-unknown-linux-gnu").unwrap();
    let v = vehicle(host.triple(), device.triple(), COMMAND_DELAY).unwrap();
    let options = PortableOptions::default();
    let network = v
        .application
        .compile_deployment(&v.plan, host.triple(), &options)
        .unwrap();
    for (role, target, wrong) in [(&v.controller, &host, &device), (&v.sensor, &device, &host)] {
        network.generate_hosted_federate(role, target).unwrap();
        assert_eq!(
            network
                .generate_hosted_federate(role, wrong)
                .unwrap_err()
                .diagnostic
                .code,
            boomerang_codegen::DiagnosticCode::TargetMismatch
        );
    }
}
