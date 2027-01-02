use boomerang_builder::compiler::*;
use boomerang_codegen::{cargo_build::CargoBuild, *};
mod contracts;
#[path = "../../common/explicit.rs"]
mod explicit;
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut cargo = CargoBuild::from_env()?;
    cargo.track_file("build.rs")?;
    cargo.track_file("contracts.rs")?;
    cargo.track_file("../../common/explicit.rs")?;
    let mut topology = ApplicationTopologyBuilder::new("multi")?;
    let route_less = cfg!(feature = "route-less") && !cfg!(feature = "single-enclave");
    // Exercise an authored name that also matches the generated runtime import.
    let source_enclave = if route_less { "runtime" } else { "source" };
    let source = contracts::producer().install(&mut topology, source_enclave, None)?;
    let sink = contracts::consumer().install(&mut topology, "sink", None)?;
    let semantics = if cfg!(feature = "physical-route") {
        ConnectionSemantics::Physical { after: None }
    } else {
        ConnectionSemantics::Logical {
            after: cfg!(feature = "delayed").then_some(SignedDuration::nanoseconds(11)),
        }
    };
    if !route_less {
        explicit::connect(&mut topology, &source.1, &sink.1, semantics)?;
    }
    let fanout = cfg!(feature = "fanout") && !route_less && !cfg!(feature = "single-enclave");
    let second = if fanout {
        let second = contracts::consumer().install(&mut topology, "second", None)?;
        explicit::connect(&mut topology, &source.1, &second.1, semantics)?;
        Some(second)
    } else {
        None
    };
    let graph = topology.finish()?;
    let mut plan = PlacementBuilder::new(&graph);
    let local = plan.federate("local")?;
    let input = plan.named_enclave(&local, source_enclave)?;
    plan.default_destination(&input)?;
    if !cfg!(feature = "single-enclave") {
        let output = plan.named_enclave(&local, "sink")?;
        plan.assign(&sink.0, &output)?;
    }
    if let Some(second) = second {
        let output = plan.named_enclave(&local, "second")?;
        plan.assign(&second.0, &output)?;
    }
    let mut compilation = Compilation::local(plan.finish()?, cargo.target().clone())?;
    let source = ImplementationId::new("source")?;
    let sink = ImplementationId::new("sink")?;
    compilation.register(
        source.clone(),
        contracts::producer().descriptor(),
        PayloadExports::new("crate::producer")?,
    )?;
    compilation.register(
        sink.clone(),
        contracts::consumer().descriptor(),
        PayloadExports::new("crate::consumer")?,
    )?;
    compilation.select(ComponentInstanceId::new(source_enclave)?, source)?;
    compilation.select(ComponentInstanceId::new("sink")?, sink.clone())?;
    if fanout {
        compilation.select(ComponentInstanceId::new("second")?, sink)?;
    }
    cargo.compile_portable(
        compilation,
        PortableOptions::default(),
        &mut std::io::stdout(),
    )?;
    Ok(())
}
