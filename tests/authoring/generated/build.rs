#[allow(dead_code, unused_imports)]
#[path = "../shared/src/application.rs"]
mod application;
#[allow(dead_code, unused_imports)]
#[path = "../shared/src/composite.rs"]
mod composite;
#[allow(dead_code, unused_imports)]
#[path = "../shared/src/deadlines.rs"]
mod deadlines;
#[allow(dead_code, unused_imports)]
#[path = "../shared/src/edges.rs"]
mod edges;
#[allow(dead_code, unused_imports)]
#[path = "../shared/src/lanes.rs"]
mod lanes;
#[allow(dead_code, unused_imports)]
#[path = "../shared/src/microsteps.rs"]
mod microsteps;
#[allow(dead_code, unused_imports)]
#[path = "../shared/src/modal.rs"]
mod modal;
#[allow(dead_code, unused_imports)]
#[path = "../shared/src/pending.rs"]
mod pending;
#[allow(dead_code, unused_imports)]
#[path = "../shared/src/repeated.rs"]
mod repeated;
#[allow(dead_code, unused_imports)]
#[path = "../shared/src/timing.rs"]
mod timing;
#[path = "../shared/src/topology.rs"]
mod topology;
fn main() -> anyhow::Result<()> {
    println!("cargo:rerun-if-changed=../shared/src");
    println!("cargo:rerun-if-changed=../generated/build.rs");
    let target = std::env::var("TARGET")?;
    let mut builder = rx::ApplicationBuilder::with_bounds("gains", bounds())?;
    topology::assemble(&mut builder)?;
    let output = boomerang_codegen::render::authored_schedule(builder.finish()?, &target)?;
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    std::fs::write(out.join("schedule.rs"), output)?;
    if std::env::var("CARGO_CFG_TARGET_OS")? == "none" {
        let memory = "../../../examples/pico/memory.x";
        println!("cargo:rerun-if-changed={memory}");
        std::fs::copy(memory, out.join("memory.x"))?;
        println!("cargo:rustc-link-search={}", out.display());
        println!("cargo:rustc-link-arg-bins=--nmagic");
        println!("cargo:rustc-link-arg-bins=-Tlink.x");
    } else {
        let bounds = rx::builder::DescriptorBounds {
            state_bytes: rx::builder::DescriptorBound::Known(128),
            ..bounds()
        };
        let schedule =
            |name: &str, app: rx::ApplicationBuilder<rx::Immediate>| -> anyhow::Result<()> {
                let output = boomerang_codegen::render::authored_schedule(app.finish()?, &target)?;
                std::fs::write(out.join(format!("{name}.rs")), output)?;
                Ok(())
            };
        macro_rules! emit {
            ($module:ident,$state:ident,$config:expr) => {{
                let mut app = rx::ApplicationBuilder::with_bounds(stringify!($module), bounds)?;
                app.component::<$module::$state>("main", $config)?;
                schedule(stringify!($module), app)?;
            }};
        }
        let mut composite = rx::ApplicationBuilder::with_bounds("composite", bounds)?;
        composite::assemble(&mut composite)?;
        schedule("composite", composite)?;
        let mut bank = rx::ApplicationBuilder::with_bounds("lanes", bounds)?;
        let source = bank.component::<lanes::Source>("source", ())?;
        let sink = bank.component::<lanes::Sink>("sink", ())?;
        for i in [0, 2] {
            bank.connect(&source.ports.out[i], &sink.ports.input[i])?;
        }
        schedule("lanes", bank)?;
        let mut app = rx::ApplicationBuilder::with_bounds("edges", bounds)?;
        let source = app
            .component_with::<edges::Source>("source", rx::config_factory!(crate::edges::burst))?;
        let sink = app.component::<edges::Sink>("sink", ())?;
        app.connect_after(
            &source.ports.streams[1].out,
            &sink.ports.input,
            std::time::Duration::from_nanos(5),
        )?;
        schedule("edges", app)?;
        emit!(repeated, Source, ());
        // The suspended local timer shares this queue with the pulse and action bursts.
        let mut pending = rx::ApplicationBuilder::with_bounds(
            "pending",
            rx::builder::DescriptorBounds {
                queue_capacity: rx::builder::DescriptorBound::Known(8),
                ..bounds
            },
        )?;
        pending.component::<pending::Pending>("main", false)?;
        schedule("pending", pending)?;
        let mut modal = rx::ApplicationBuilder::with_bounds("modal", bounds)?;
        modal.component::<modal::ModalBasic>("main", ())?;
        let graph = modal.finish()?;
        // A handwritten target supplies the same signatures without macro-generated adapters.
        use boomerang_codegen::render::{local_runner, RunnerConstructor, RunnerTarget};
        let manual = RunnerTarget {
            state: "crate::Manual".into(),
            constructor: RunnerConstructor::Default,
            config: "()".into(),
        };
        let explicit = local_runner(
            &graph.compile_for(&target)?,
            [("main".into(), manual)].into(),
        )?;
        std::fs::write(out.join("manual.rs"), explicit)?;
        let authored = boomerang_codegen::render::authored_schedule(graph, &target)?;
        std::fs::write(out.join("modal.rs"), authored)?;
        emit!(timing, Parent, ());
        emit!(deadlines, Timed, ());
        emit!(microsteps, Microsteps, ());
    }
    Ok(())
}

fn bounds() -> rx::builder::DescriptorBounds {
    use rx::builder::{DescriptorBound::Known, DescriptorBounds};
    DescriptorBounds {
        queue_capacity: Known(4),
        payload_bytes: Known(64),
        state_bytes: Known(16),
        scratch_bytes: Known(64),
    }
}
