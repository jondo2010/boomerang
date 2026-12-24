//! Generate the local application, two Federates and the RTI from one topology.
#![deny(clippy::missing_docs_in_private_items)]

use boomerang_builder::compiler::{DeploymentBuilder, FederateHandle, ResolveError};
use boomerang_codegen::{cargo_build::CargoBuild, Application, PortableOptions};

#[path = "src/components.rs"]
mod components;
#[path = "topology.rs"]
mod topology;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut cargo = CargoBuild::from_env()?;
    cargo.track_file("build.rs")?;
    cargo.track_file("topology.rs")?;
    cargo.track_file("src/components.rs")?;

    use boomerang::builder::{DescriptorBound::Known, DescriptorBounds};
    let bounds = DescriptorBounds {
        queue_capacity: Known(16),
        payload_bytes: Known(2048),
        state_bytes: Known(256),
        scratch_bytes: Known(4096),
    };
    let mut topology = boomerang::TopologyBuilder::with_bounds("source-sink", bounds)?;
    let (source, sink) = topology::assemble(&mut topology)?;
    let graph = topology.finish()?;
    let topology = graph.topology();
    let target = cargo.target().triple();
    let place = |deployment: &mut DeploymentBuilder<'_>,
                 sender: &FederateHandle,
                 receiver: &FederateHandle|
     -> Result<(), ResolveError> {
        let outgoing = deployment.enclave(sender, "source")?;
        deployment.assign(&source, &outgoing)?;
        let incoming = deployment.enclave(receiver, "sink")?;
        deployment.assign(&sink, &incoming)?;
        Ok(())
    };
    let mut local = DeploymentBuilder::new(topology);
    let host = local.federate("host")?;
    place(&mut local, &host, &host)?;
    let local_config = local.finish()?;
    let mut network = DeploymentBuilder::new(topology);
    let producer = network.federate("producer")?;
    let consumer = network.federate("consumer")?;
    place(&mut network, &producer, &consumer)?;
    let network_config = network.finish()?;

    let application = Application::from_authored_in(graph, "deployment")?;

    let options = PortableOptions {
        payload_slots: 8,
        ..PortableOptions::default()
    };
    let local = application.compile_deployment(&local_config, target, &options)?;
    let network = application.compile_deployment(&network_config, target, &options)?;

    let mut stdout = std::io::stdout();
    cargo
        .output_file("local.rs")?
        .generate_federate(&local, &host, &mut stdout)?;
    cargo
        .output_file("producer.rs")?
        .generate_hosted_federate(&network, &producer, &mut stdout)?;
    cargo
        .output_file("consumer.rs")?
        .generate_hosted_federate(&network, &consumer, &mut stdout)?;
    cargo
        .output_file("rti.rs")?
        .generate_coordination(&network, &mut stdout)?;
    Ok(())
}
