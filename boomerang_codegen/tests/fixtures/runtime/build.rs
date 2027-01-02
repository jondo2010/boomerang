//! Build a generated application against explicit target callback modules.
#![deny(clippy::missing_docs_in_private_items)]

use boomerang_builder::compiler::*;
use boomerang_codegen::{cargo_build::CargoBuild, *};

mod contracts;
#[path = "../../common/explicit.rs"]
mod explicit;

/// Select the requested contract and build its local execution image.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut cargo = CargoBuild::from_env()?;
    println!("cargo:rerun-if-env-changed=BOOMERANG_S3A_EVIDENCE");
    for file in ["build.rs", "contracts.rs", "../../common/explicit.rs"] {
        cargo.track_file(file)?;
    }
    let (case, path) = [
        ("timer", "crate::periodic"),
        ("modal", "crate::modal"),
        ("history", "crate::history_node"),
        ("deadline", "crate::deadline_node"),
        ("release", "crate::release_node"),
        ("reset", "crate::reset_node"),
        ("hosted", "crate::external"),
    ]
    .into_iter()
    .find(|(name, _)| {
        std::env::var_os(format!("CARGO_FEATURE_{}_CASE", name.to_uppercase())).is_some()
    })
    .unwrap_or(("node", "crate::node"));
    let definition = if case == "node" {
        contracts::node()
    } else {
        contracts::scenario(case)
    };
    let descriptor = definition.descriptor();
    let mut topology = ApplicationTopologyBuilder::new(case)?;
    let first = definition.install(&mut topology, "first", None)?;
    if case == "node" {
        let second = contracts::node().install(&mut topology, "second", None)?;
        explicit::connect(
            &mut topology,
            &first.1,
            &second.1,
            ConnectionSemantics::Logical { after: None },
        )?;
    }
    let graph = topology.finish()?;
    let mut plan = PlacementBuilder::new(&graph);
    let local = plan.federate("local")?;
    let enclave = plan.named_enclave(&local, "first")?;
    plan.default_destination(&enclave)?;
    let mut compilation = Compilation::local(plan.finish()?, cargo.target().clone())?;

    let implementation = ImplementationId::new(case)?;
    let broken = [
        "MISSING_EXPORT",
        "WRONG_TYPE",
        "FINGERPRINT_MISMATCH",
        "ABI_MISMATCH",
    ]
    .iter()
    .any(|name| std::env::var_os(format!("CARGO_FEATURE_{name}")).is_some());

    compilation.register(
        implementation.clone(),
        descriptor.clone(),
        PayloadExports::new(if broken { "crate::broken" } else { path })?,
    )?;
    compilation.select(ComponentInstanceId::new("first")?, implementation.clone())?;
    if case == "node" {
        compilation.register(
            ImplementationId::new("unused")?,
            descriptor,
            PayloadExports::new("crate::missing_target::payload")?,
        )?;
        compilation.select(ComponentInstanceId::new("second")?, implementation)?;
    }
    let mut options = PortableOptions::default();
    if case == "release" {
        // Both tags fit in one work grant across destruction of the first port value.
        options.work_per_turn = 1024;
    }
    if case == "deadline" {
        options.reactions.insert(
            (
                ComponentInstanceId::new("first")?,
                boomerang_builder::ReactionSlotId::new("DeadlineNode/body")?,
            ),
            local::PortableReactionPolicy {
                priority: 0,
                deadline: Some(local::PortableDeadline {
                    relative_nanos: 5,
                    on_miss: Some(local::PortableDeadlineMiss::Handler(
                        boomerang_builder::ReactionSlotId::new("DeadlineNode/handler")?,
                    )),
                }),
            },
        );
    }
    if cfg!(feature = "batch-case") {
        options.infer_parallel_lanes = true;
        options.commands_per_invocation = 3;
    }
    cargo.compile_portable(
        select_measurements(compilation)?,
        options,
        &mut std::io::stdout(),
    )?;
    Ok(())
}

/// Adds layout measurements when the resource fixture requests them.
fn select_measurements(
    compilation: Compilation,
) -> Result<Compilation, boomerang_codegen::CompilationError> {
    if cfg!(feature = "resource-manifest") {
        compilation.with_resource_manifest("crate::Application")
    } else {
        Ok(compilation)
    }
}
