//! Compile reactor metadata on the host; generate the target application directly.
/// Host signature only. Metadata collection never writes a GPIO.
struct Led;
impl Led {
    fn set(&mut self, _: bool) {
        unreachable!("build scripts cannot drive the LED")
    }
}
#[path = "src/components.rs"]
mod components;
mod topology;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    use boomerang_codegen::{cargo_build::CargoBuild, PortableOptions};
    let mut cargo = CargoBuild::from_env()?;
    for file in ["build.rs", "src/components.rs", "topology.rs", "memory.x"] {
        cargo.track_file(file)?;
    }
    let dual = cfg!(feature = "dual");
    let compilation = topology::compilation(cargo.target().clone(), dual)?;
    let (compilation, options) = if dual {
        (
            compilation,
            PortableOptions {
                payload_slots: 8,
                ..PortableOptions::default()
            },
        )
    } else {
        (
            compilation.with_resource_manifest("crate::Application")?,
            PortableOptions::default(),
        )
    };
    cargo.compile_portable(compilation, options, &mut std::io::stdout())?;
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").ok_or("missing OUT_DIR")?);
    std::fs::copy("memory.x", out.join("memory.x"))?;
    println!("cargo:rustc-link-search={}", out.display());
    println!("cargo:rustc-link-arg-bins=--nmagic");
    println!("cargo:rustc-link-arg-bins=-Tlink.x");
    Ok(())
}
