//! Generates four applications with the production portable compiler.
use boomerang_builder::compiler::*;
use boomerang_codegen::{
    cargo_build::CargoBuild, CodegenInput, Compilation, PortableOptions, TargetContext,
};
include!("declarations.rs");

fn main() -> Result<(), Box<dyn std::error::Error>> {
    for path in ["build.rs", "declarations.rs", "src/application.rs"] {
        println!("cargo:rerun-if-changed={path}");
    }
    let cargo = CargoBuild::from_env()?;
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let mut modules = String::new();
    for family in ["chain", "fanout"] {
        for size in [4, 16] {
            let module = format!("{family}_{size}");
            let source = compile(cargo.target().clone(), family, size)?;
            std::fs::write(out.join(format!("{module}.rs")), source)?;
            modules.push_str(&format!("#[allow(clippy::type_complexity)] pub mod {module} {{ include!(concat!(env!(\"OUT_DIR\"), \"/{module}.rs\")); include!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/src/application.rs\"));\n"));
            modules.push_str("/// Checks callback counts and values outside timed execution.\npub fn validate(app: &App) { crate::check(&app.states().s0.0, true);\n");
            for node in 1..=size {
                modules.push_str(&format!("crate::check(&app.states().s{node}.0, false);\n"));
            }
            modules.push_str("}}\n");
        }
    }
    std::fs::write(out.join("applications.rs"), modules)?;
    Ok(())
}

fn compile(
    target: TargetContext,
    family: &str,
    size: usize,
) -> Result<String, Box<dyn std::error::Error>> {
    use boomerang::builder::{DescriptorBound::Known, DescriptorBounds};
    let bounds = |queue| DescriptorBounds {
        queue_capacity: Known(queue),
        payload_bytes: Known(65536),
        state_bytes: Known(4096),
        scratch_bytes: Known(262144),
    };
    let mut topology = boomerang::ApplicationBuilder::with_bounds("scheduler-bench", bounds(5))?;
    let source = topology.component::<Source>("n000", ())?;
    let mut previous = source.ports.output.clone();
    for n in 1..=size {
        let hop = topology.component_with_bounds::<Hop>(&format!("n{n:03}"), (), bounds(2))?;
        topology.connect(
            if family == "chain" {
                &previous
            } else {
                &source.ports.output
            },
            &hop.ports.input,
        )?;
        previous = hop.ports.output;
    }
    let graph = topology.finish()?;
    let mut placement = PlacementBuilder::new(graph.topology());
    let local = placement.federate("local")?;
    let enclave = placement.named_enclave(&local, "n000")?;
    placement.default_destination(&enclave)?;
    let plan = placement.finish()?;
    let compilation =
        Compilation::local_application(CodegenInput::from_authored(graph)?, plan, target)?;
    Ok(compilation
        .compile_portable(PortableOptions {
            admissions: 1,
            commands_per_invocation: 3,
            payload_slots: size as u32 + 4,
            work_per_turn: 32,
            ..Default::default()
        })?
        .source)
}
