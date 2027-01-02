//! Generate local and TCP deployments with two sources and three receivers.
#![deny(clippy::missing_docs_in_private_items)]

use boomerang_builder::compiler::{FederateHandle, PlacementBuilder, ResolveError};
use boomerang_codegen::{cargo_build::CargoBuild, CodegenInput, PortableOptions};
use components::Sink;

#[expect(
    dead_code,
    reason = "The fixture extends the pair before assembly finishes."
)]
#[path = "../../examples/deployment/src/components.rs"]
mod components;
#[path = "src/extra.rs"]
mod extra;
#[path = "src/initialization.rs"]
mod initialization;
#[path = "src/physical.rs"]
mod physical;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut cargo = CargoBuild::from_env()?;
    cargo.track_file("build.rs")?;
    cargo.track_file("src/physical.rs")?;
    cargo.track_file("src/extra.rs")?;
    cargo.track_file("src/initialization.rs")?;
    cargo.track_file("../../examples/deployment/src/components.rs")?;

    let bounds = bounds();
    let mut topology = boomerang::ApplicationBuilder::new("source-sink")?;
    let (source, sink) = components::declare(&mut topology)?;
    let other = topology.component_with::<components::Source>(
        "second",
        boomerang::config_factory!(core::default::Default::default),
    )?;
    let copy = topology.component::<Sink>("audit", ())?;
    let check = topology.component::<Sink>("check", ())?;
    use boomerang::prelude::connect;
    topology.connections([
        connect(&source.ports.output, &copy.ports.input),
        connect(&other.ports.output, &check.ports.input).after(std::time::Duration::from_millis(
            if cfg!(feature = "delayed") { 250 } else { 0 },
        )),
    ])?;
    let app = topology.finish()?;
    let resolved = app
        .deployment()
        .bind::<extra::Marker>(&other, ())?
        .resolve_with_bounds(bounds)?;
    let topology = resolved.topology();
    let source = resolved.instance(&source)?;
    let sink = resolved.instance(&sink)?;
    let other = resolved.instance(&other)?;
    let copy = resolved.instance(&copy)?;
    let check = resolved.instance(&check)?;

    let target = cargo.target().triple();
    let place = |deployment: &mut PlacementBuilder<'_>,
                 sender: &FederateHandle,
                 receiver: &FederateHandle|
     -> Result<(), ResolveError> {
        let outgoing = deployment.enclave(sender, "source")?;
        deployment.assign(source, &outgoing)?;
        let incoming = deployment.enclave(
            if cfg!(feature = "mixed") {
                sender
            } else {
                receiver
            },
            "sink",
        )?;
        deployment.assign(sink, &incoming)?;
        let marker = deployment.enclave(sender, "second")?;
        deployment.assign(other, &marker)?;
        let audit = deployment.enclave(receiver, "audit")?;
        deployment.assign(copy, &audit)?;
        deployment.assign(check, &audit)?;
        Ok(())
    };
    let shared_config = PlacementBuilder::local(topology)?;
    let mut local = PlacementBuilder::new(topology);
    let host = local.federate("host")?;
    place(&mut local, &host, &host)?;
    let local_config = local.finish()?;
    let mut network = PlacementBuilder::new(topology);
    let producer = network.federate("producer")?;
    let consumer = network.federate("consumer")?;
    place(&mut network, &producer, &consumer)?;
    let network_config = network.finish()?;

    let marker = other.id().clone();
    let graph = boomerang_builder::authoring::AuthoredApplication::from(resolved.into_graph());
    // The selected marker supplies its own literal instead of the source factory.
    assert!(matches!(
        graph.bindings[&marker].config,
        boomerang_builder::authoring::RootConfig::Literal(_)
    ));
    let application = CodegenInput::from_authored_in(graph, "deployment_tests")?;
    let options = PortableOptions {
        payload_slots: 8,
        ..PortableOptions::default()
    };
    let shared = application.compile_deployment(&shared_config, target, &options)?;
    let local_options = PortableOptions {
        payload_slots: 9,
        ..Default::default()
    };
    let local = application.compile_deployment(&local_config, target, &local_options)?;
    // The shutdown probe fills every receiving slot. Each tag can enqueue both
    // a publication and a completion before the writer runs. Leave space in
    // the 16-entry FIFO for the delayed marker and shutdown messages.
    let network_options = PortableOptions {
        payload_slots: 6,
        ..Default::default()
    };
    let network = application.compile_deployment(&network_config, target, &network_options)?;

    let mut stdout = std::io::stdout();
    cargo.output_file("shared.rs")?.generate_federate(
        &shared,
        &shared_config.local_member().unwrap(),
        &mut stdout,
    )?;
    cargo
        .output_file("local.rs")?
        .generate_hosted_local(&local, &host, &mut stdout)?;
    cargo
        .output_file("producer.rs")?
        .generate_hosted_federate(&network, &producer, &mut stdout)?;
    cargo
        .output_file("consumer.rs")?
        .generate_hosted_federate(&network, &consumer, &mut stdout)?;
    cargo
        .output_file("rti.rs")?
        .generate_coordination(&network, &mut stdout)?;
    let mut setup = boomerang::ApplicationBuilder::new("initialization")?;
    setup.component_with::<initialization::Parent>(
        "parent",
        boomerang::config_factory!(crate::initialization::settings),
    )?;
    let graph = setup
        .finish()?
        .deployment()
        .resolve_with_bounds(bounds)?
        .into_graph();
    let plan = PlacementBuilder::local(graph.topology())?;
    let setup = CodegenInput::from_authored(graph)?;
    let setup = setup.compile_deployment(&plan, target, &options)?;
    cargo.output_file("initialization.rs")?.generate_federate(
        &setup,
        &plan.local_member().unwrap(),
        &mut stdout,
    )?;
    let mut inputs = boomerang::ApplicationBuilder::with_bounds("inputs", bounds)?;
    let device = inputs.component::<physical::Device>("device", ())?;
    let graph = inputs.finish()?;
    let plan = PlacementBuilder::local(graph.topology())?;
    let mut inputs = CodegenInput::from_authored(graph)?;
    let member = plan.local_member().unwrap();
    let unbound = inputs.compile_deployment(&plan, target, &options)?;
    let error = unbound
        .generate_federate(&member, cargo.target())
        .unwrap_err();
    assert!(error.to_string().contains("physical sender"), "{error}");
    inputs.bind_physical_sender(device.id(), "sample", "crate::enqueue")?;
    let inputs = inputs.compile_deployment(&plan, target, &options)?;
    cargo
        .output_file("physical.rs")?
        .generate_federate(&inputs, &member, &mut stdout)?;
    feedback(&cargo, &options)
}

/// Run the same feedback loop across Federates and between Enclaves in the left Federate.
fn feedback(
    cargo: &CargoBuild,
    options: &PortableOptions,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut graph = boomerang::ApplicationBuilder::with_bounds("feedback", bounds())?;
    let pairs = [("left", "right"), ("first", "second")];
    let mut relays = Vec::new();
    let observer = graph.component::<Sink>("observer", ())?;
    for (from, to) in pairs {
        let a = graph.component::<extra::Relay>(from, ())?;
        let b = graph.component::<extra::Relay>(to, ())?;
        if from == "first" {
            // Several local leases remain pending when the relays request shutdown.
            graph.connect_after(
                &a.ports.output,
                &observer.ports.input,
                std::time::Duration::from_millis(200),
            )?;
        }
        for (output, input) in [
            (&a.ports.output, &b.ports.input),
            (&b.ports.output, &a.ports.input),
        ] {
            graph.connect_after(output, input, std::time::Duration::from_millis(25))?;
        }
        relays.extend([(from, a), (to, b)]);
    }
    let graph = graph.finish()?;
    let topology = graph.topology();
    let mut placement = PlacementBuilder::new(topology);
    let left = placement.federate("left")?;
    let right = placement.federate("right")?;
    for (name, relay) in &relays {
        let member = if *name == "right" { &right } else { &left };
        let enclave = placement.named_enclave(member, name)?;
        placement.assign(relay, &enclave)?;
    }
    let destination = placement.named_enclave(&left, "observer")?;
    placement.assign(&observer, &destination)?;
    let config = placement.finish()?;
    let app = CodegenInput::from_authored_in(graph, "deployment_tests")?;
    let network = app.compile_deployment(&config, cargo.target().triple(), options)?;
    let mut stdout = std::io::stdout();
    for (name, member) in [("left", &left), ("right", &right)] {
        cargo
            .output_file(&format!("{name}.rs"))?
            .generate_hosted_federate(&network, member, &mut stdout)?;
    }
    cargo
        .output_file("feedback.rs")?
        .generate_coordination(&network, &mut stdout)?;
    Ok(())
}

/// Reserve bounded storage for each authored deployment component.
fn bounds() -> boomerang::builder::DescriptorBounds {
    use boomerang::builder::{DescriptorBound::Known, DescriptorBounds};
    DescriptorBounds {
        queue_capacity: Known(16),
        payload_bytes: Known(2048),
        state_bytes: Known(256),
        scratch_bytes: Known(4096),
    }
}
