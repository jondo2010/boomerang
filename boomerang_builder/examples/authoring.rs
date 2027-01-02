//! Demonstrate the `boomerang_builder` authoring and compilation interface with
//! a simple reactor. We intentionally do not feed it into the runtime.
//!
//! It explicitly demonstrates the compilation stages:
//!
//!      ReactorBuilder
//!          ↓
//!      ConfiguredComponent
//!          ↓
//!      TopologyDraft
//!          ↓
//!      AuthoredApplication
//!          ↓
//!      LocalProgram

use boomerang_builder::{
    authoring::{AuthoredApplication, InputPort, OutputPort, ReactorBuilder},
    compiler::{ConfiguredComponent, LocalProgram, TopologyDraft, TopologyInput, TopologyOutput},
    DescriptorBound, DescriptorBounds,
};

fn main() -> Result<(), anyhow::Error> {
    let declaration: Threshold = threshold()?;
    let application: AuthoredApplication = author(declaration)?;
    // This example needs neither observation mappings nor recorded input providers.
    let program: LocalProgram = application.compile_host(None, None)?;

    let (image, schedule) = program.parts();
    println!("Scheduled reactions: {}", schedule.image().reactions.len());
    for id in image.reactions().keys() {
        let callback = image.authored_callback(id).expect("declared reaction");
        println!("{}.{}", callback.component, callback.method.name);
        for parameter in &callback.layout.parameters {
            println!(
                "  {:?} {} -> {:?}",
                parameter.role, parameter.path, parameter.port
            );
        }
    }
    Ok(())
}

/// The definition and its typed port handles can serve several instances.
struct Threshold {
    reactor: ReactorBuilder,
    reading: InputPort<u32>,
    alarm: OutputPort<bool>,
}

/// Declare the interface for a "threshold reactor" with a u32 reading and a bool alarm.
fn threshold() -> Result<Threshold, anyhow::Error> {
    let mut reactor = ReactorBuilder::new("ThresholdPorts", "Threshold")?;
    let reading = reactor.input::<u32>("reading", "example/reading/v1")?;
    let alarm = reactor.output::<bool>("alarm", "example/alarm/v1")?;
    reactor
        .reaction("check")
        .trigger(&reading)
        .read(&reading)
        .write(&alarm)
        .finish()?;
    Ok(Threshold {
        reactor,
        reading,
        alarm,
    })
}

fn author(declaration: Threshold) -> Result<AuthoredApplication, anyhow::Error> {
    let component: ConfiguredComponent =
        declaration.reactor.resolve_with_bounds(DescriptorBounds {
            queue_capacity: DescriptorBound::Known(4),
            payload_bytes: DescriptorBound::Known(128),
            state_bytes: DescriptorBound::Known(128),
            scratch_bytes: DescriptorBound::Known(128),
        })?;

    let mut draft = TopologyDraft::new("monitor")?;
    let detector = draft.install("detector", &component)?;
    let input: TopologyInput<u32> = detector.input(&declaration.reading)?;
    let output: TopologyOutput<bool> = detector.output(&declaration.alarm)?;
    println!("Input  {}: u32", input.id());
    println!("Output {}: bool", output.id());

    Ok(draft.finish()?)
}
