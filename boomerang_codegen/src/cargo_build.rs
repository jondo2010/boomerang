//! Cargo build-script integration for the [crate-level workflow](crate).
//!
//! Construct the adapter with [`CargoBuild::from_env`].
//! Declare topology inputs with [`CargoBuild::track_file`] and [`CargoBuild::track_env`].
//! Pass build-script stdout to [`CargoBuild::compile`] for Cargo rerun directives.
//! Select a source filename with [`CargoBuild::output_file`] and include it from `OUT_DIR`.
//! Typed members default to `member-<id>.rs`. Other outputs default to `boomerang.rs`.
use crate::{Compilation, CompilationError, DiagnosticCode, Stage, TargetContext};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
};

/// Retain compiler measurements outside loadable ELF segments.
const RESOURCE_LINKER_SCRIPT: &str = "SECTIONS {\n  .boomerang.resources 0 (INFO) : ALIGN(8) {\n    KEEP(*(.boomerang.resources))\n  }\n} INSERT AFTER .text;\n";

/// Owns generated source, the optional resource linker fragment, and publication temporaries.
#[derive(Clone, Debug)]
pub struct CargoBuild {
    /// Cargo output directory that owns the final source file and publication temporaries.
    output: PathBuf,
    /// Rust source filename within the output directory.
    filename: Option<String>,
    /// Captured target triple and Cargo configuration facts required by the compilation.
    target: TargetContext,
    /// Declared topology input paths emitted through Cargo rerun directives.
    files: BTreeSet<String>,
    /// Target and application environment names emitted through Cargo rerun directives.
    environment: BTreeSet<String>,
}
impl CargoBuild {
    /// Capture Cargo's target facts and output directory.
    ///
    /// Both `TARGET` and `OUT_DIR` are required.
    pub fn from_env() -> Result<Self, CompilationError> {
        let values = std::env::vars_os()
            .filter_map(|(key, value)| {
                let key = key.into_string().ok()?;
                (key == "TARGET" || key == "OUT_DIR" || key.starts_with("CARGO_CFG_"))
                    .then_some((key, value))
            })
            .map(|(key, value)| {
                value
                    .into_string()
                    .map(|value| (key, value))
                    .map_err(|_| invalid("Cargo context is not UTF-8"))
            })
            .collect::<Result<BTreeMap<_, _>, _>>()?;
        Self::from_values(&values)
    }
    /// Inject Cargo values without mutating process-global environment (useful in tests).
    pub fn from_values(values: &BTreeMap<String, String>) -> Result<Self, CompilationError> {
        let triple = values.get("TARGET").ok_or_else(|| {
            CompilationError::new(
                Stage::Cargo,
                DiagnosticCode::MissingTarget,
                "Cargo TARGET is required",
            )
        })?;
        directive_value(triple)?;
        let output = values
            .get("OUT_DIR")
            .ok_or_else(|| invalid("Cargo OUT_DIR is required"))?;
        let mut cfg = BTreeMap::new();
        for (key, value) in values
            .iter()
            .filter(|(key, _)| key.starts_with("CARGO_CFG_"))
        {
            env_name(key)?;
            directive_value(value)?;
            cfg.insert(key.clone(), value.clone());
        }
        Self::from_context(output, TargetContext::new(triple)?.with_cfg(cfg))
    }
    /// Use an explicit target and output directory, without environment access.
    pub fn from_context(
        output: impl AsRef<Path>,
        target: TargetContext,
    ) -> Result<Self, CompilationError> {
        if output.as_ref().as_os_str().is_empty() {
            return Err(invalid("output directory is empty"));
        }
        let mut environment = BTreeSet::from(["TARGET".into()]);
        environment.extend(target.cfg().keys().cloned());
        // Track well-known facts even when absent in an injected context.
        environment.extend(
            [
                "CARGO_CFG_TARGET_ARCH",
                "CARGO_CFG_TARGET_OS",
                "CARGO_CFG_TARGET_ENV",
                "CARGO_CFG_TARGET_VENDOR",
                "CARGO_CFG_TARGET_ENDIAN",
                "CARGO_CFG_TARGET_POINTER_WIDTH",
                "CARGO_CFG_TARGET_FEATURE",
                "CARGO_CFG_TARGET_FAMILY",
                "CARGO_CFG_TARGET_HAS_ATOMIC",
                "CARGO_CFG_PANIC",
            ]
            .map(str::to_owned),
        );
        Ok(Self {
            output: output.as_ref().to_owned(),
            filename: None,
            target,
            files: BTreeSet::new(),
            environment,
        })
    }
    /// Select a Rust source file directly inside `OUT_DIR`.
    ///
    /// The returned adapter inherits the current target and tracked inputs.
    /// The original adapter keeps its filename. Use a distinct name for each artifact.
    /// For example, include `local.rs` with `include!(concat!(env!("OUT_DIR"), "/local.rs"))`.
    pub fn output_file(&self, filename: &str) -> Result<Self, CompilationError> {
        directive_value(filename)?;
        if !filename.ends_with(".rs") || filename == ".rs" || filename.contains(['/', '\\', ':']) {
            return Err(invalid("expected a single .rs filename inside OUT_DIR"));
        }
        Ok(Self {
            filename: Some(filename.to_owned()),
            ..self.clone()
        })
    }

    /// Target facts for this Cargo invocation.
    pub fn target(&self) -> &TargetContext {
        &self.target
    }
    /// Track a source file or directory read by the build script, relative to its package.
    pub fn track_file(&mut self, path: impl AsRef<Path>) -> Result<(), CompilationError> {
        let path = path
            .as_ref()
            .to_str()
            .ok_or_else(|| invalid("tracked path is not UTF-8"))?;
        directive_value(path)?;
        if path.is_empty() {
            return Err(invalid("tracked path is empty"));
        }
        self.files.insert(path.into());
        Ok(())
    }
    /// Track an additional environment input; names must be portable identifiers.
    pub fn track_env(&mut self, name: impl AsRef<str>) -> Result<(), CompilationError> {
        let name = name.as_ref();
        env_name(name)?;
        self.environment.insert(name.into());
        Ok(())
    }
    /// Consume the compilation request and atomically publish the selected source file.
    ///
    /// The compilation must contain the adapter's complete target context.
    /// Identical bytes preserve the final file's modification time.
    /// On failure, remove prior final output. Return a publication error if removal fails.
    /// Preserve unrelated files in `OUT_DIR`.
    /// Pass `&mut std::io::stdout()` from `build.rs` to emit Cargo rerun directives.
    pub fn compile(
        &self,
        compilation: Compilation,
        directives: &mut impl Write,
    ) -> Result<PathBuf, CompilationError> {
        self.compile_portable(compilation, crate::PortableOptions::default(), directives)
    }

    /// Publish replacement application definitions to the selected source file.
    pub fn compile_portable(
        &self,
        compilation: crate::Compilation,
        options: crate::PortableOptions,
        directives: &mut impl Write,
    ) -> Result<PathBuf, CompilationError> {
        let linker = compilation.resource_manifest_enabled()
            && !self.target.triple().as_str().contains("apple");
        self.publish(directives, linker, || {
            if compilation.target() != &self.target {
                return Err(CompilationError::new(
                    Stage::Target,
                    DiagnosticCode::TargetMismatch,
                    "compilation target context differs from Cargo target context",
                ));
            }
            compilation
                .compile_portable(options)
                .map(|output| output.source)
        })
    }

    /// Publish the selected member from a deployment already lowered for all members.
    pub fn generate_federate<'m>(
        &self,
        deployment: &crate::PortableDeployment<'_>,
        member: impl Into<crate::Member<'m>>,
        directives: &mut impl Write,
    ) -> Result<PathBuf, CompilationError> {
        self.publish_member(
            deployment,
            member.into(),
            directives,
            crate::application::MemberOutput::Portable(None),
        )
    }

    /// Publish a generated member for `boomerang_hosted` with its `federated` feature enabled.
    /// See [`crate::PortableDeployment::generate_hosted_federate`] for route requirements.
    pub fn generate_hosted_federate<'m>(
        &self,
        deployment: &crate::PortableDeployment<'_>,
        member: impl Into<crate::Member<'m>>,
        directives: &mut impl Write,
    ) -> Result<PathBuf, CompilationError> {
        self.publish_member(
            deployment,
            member.into(),
            directives,
            crate::application::MemberOutput::Hosted,
        )
    }

    /// Generate a local deployment with compiler-sized native lease storage.
    pub fn generate_hosted_local<'m>(
        &self,
        deployment: &crate::PortableDeployment<'_>,
        member: impl Into<crate::Member<'m>>,
        directives: &mut impl Write,
    ) -> Result<PathBuf, CompilationError> {
        self.publish_member(
            deployment,
            member.into(),
            directives,
            crate::application::MemberOutput::HostedLocal,
        )
    }

    /// Validate ownership before selecting a path or removing stale output.
    fn publish_member(
        &self,
        deployment: &crate::PortableDeployment<'_>,
        member: crate::Member<'_>,
        directives: &mut impl Write,
        output: crate::application::MemberOutput<'_>,
    ) -> Result<PathBuf, CompilationError> {
        let name = deployment.member_name(member)?;
        let adapter;
        let publisher = if self.filename.is_none() && matches!(member, crate::Member::Typed(_)) {
            // Escape uppercase and punctuation to keep names distinct on case-insensitive volumes.
            use std::fmt::Write;
            let mut stem = String::from("member-");
            for byte in name.bytes() {
                if byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-' {
                    stem.push(char::from(byte));
                } else {
                    write!(stem, "_{byte:02x}").expect("string write");
                }
            }
            adapter = self.output_file(&format!("{stem}.rs"))?;
            &adapter
        } else {
            self
        };
        publisher.publish(directives, false, || {
            deployment.render_member(name, &self.target, output)
        })
    }

    /// Publish the RTI tables from the same validated image as its members.
    pub fn generate_coordination(
        &self,
        deployment: &crate::PortableDeployment<'_>,
        directives: &mut impl Write,
    ) -> Result<PathBuf, CompilationError> {
        self.publish(directives, false, || deployment.generate_coordination())
    }

    /// Compile target-neutral coordination definitions and publish the selected source file.
    ///
    /// The RTI package owns this adapter's target context; no member target is selected.
    /// Publication, rerun directives, and stale-output removal match [`Self::compile`].
    pub fn compile_coordination(
        &self,
        inputs: crate::DeploymentInputs,
        directives: &mut impl Write,
    ) -> Result<PathBuf, CompilationError> {
        self.publish(directives, false, || {
            inputs.compile_coordination().map(|output| output.source)
        })
    }

    /// Publish portable coordination tables with the same options as the member artifacts.
    pub fn compile_portable_coordination(
        &self,
        inputs: crate::DeploymentInputs,
        options: &crate::PortableOptions,
        directives: &mut impl Write,
    ) -> Result<PathBuf, CompilationError> {
        self.publish(directives, false, || {
            inputs
                .compile_portable_coordination(options)
                .map(|output| output.source)
        })
    }

    /// Publish either compilation path with one atomic-write and invalidation policy.
    fn publish(
        &self,
        directives: &mut impl Write,
        linker: bool,
        generate: impl FnOnce() -> Result<String, CompilationError>,
    ) -> Result<PathBuf, CompilationError> {
        let filename = self.filename.as_deref().unwrap_or("boomerang.rs");
        let destination = self.output.join(filename);
        let stem = filename
            .strip_suffix(".rs")
            .expect("validated Rust filename");
        let linker_path = self.output.join(format!("{stem}-resources.x"));
        let result = (|| {
            for file in &self.files {
                writeln!(directives, "cargo:rerun-if-changed={file}").map_err(io_error)?;
            }
            for name in &self.environment {
                writeln!(directives, "cargo:rerun-if-env-changed={name}").map_err(io_error)?;
            }
            let source = generate()?;
            fs::create_dir_all(&self.output).map_err(io_error)?;
            if linker {
                let path = linker_path
                    .to_str()
                    .ok_or_else(|| invalid("linker path is not UTF-8"))?;
                directive_value(path)?;
                publish_file(&linker_path, RESOURCE_LINKER_SCRIPT.as_bytes())?;
                writeln!(directives, "cargo:rustc-link-arg=-T{path}").map_err(io_error)?;
            } else {
                remove_owned(&linker_path)?;
            }
            publish_file(&destination, source.as_bytes())?;
            Ok(destination.clone())
        })();
        if let Err(generation_error) = &result {
            for path in [&destination, &linker_path] {
                if let Err(error) = remove_owned(path) {
                    return Err(CompilationError::new(Stage::Publish, DiagnosticCode::Io,
                        format!("generation failed ({generation_error}) and stale output could not be removed: {error}")).cause(error));
                }
            }
        }
        result
    }
}
/// Report a rejected Cargo input at the configuration stage.
fn invalid(message: impl Into<String>) -> CompilationError {
    CompilationError::new(Stage::Cargo, DiagnosticCode::InvalidInput, message)
}
/// Reject line breaks and NUL bytes in a Cargo directive.
fn directive_value(value: &str) -> Result<(), CompilationError> {
    if value.contains(['\n', '\r', '\0']) {
        return Err(invalid(
            "Cargo directive values cannot contain newlines or NUL",
        ));
    }
    Ok(())
}
/// Require an ASCII identifier for an environment input.
fn env_name(name: &str) -> Result<(), CompilationError> {
    let mut bytes = name.bytes();
    if !bytes
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
        || !bytes.all(|c| c.is_ascii_alphanumeric() || c == b'_')
    {
        return Err(invalid(format!("invalid environment input name '{name}'")));
    }
    Ok(())
}
/// Preserve the underlying I/O error in a publication diagnostic.
fn io_error(error: std::io::Error) -> CompilationError {
    CompilationError::new(Stage::Publish, DiagnosticCode::Io, error.to_string()).cause(error)
}

/// Remove a generated file if it still exists.
fn remove_owned(path: &Path) -> Result<(), CompilationError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io_error(error)),
    }
}
/// Publish changed bytes through a temporary file in the destination directory.
fn publish_file(destination: &Path, bytes: &[u8]) -> Result<(), CompilationError> {
    if fs::symlink_metadata(destination).is_ok_and(|m| m.is_file() && !m.file_type().is_symlink())
        && fs::read(destination).is_ok_and(|previous| previous == bytes)
    {
        return Ok(());
    }
    let parent = destination.parent().expect("owned publication child");
    let mut temporary = tempfile::Builder::new()
        .prefix(".boomerang-")
        .tempfile_in(parent)
        .map_err(io_error)?;
    temporary.write_all(bytes).map_err(io_error)?;
    temporary.as_file().sync_all().map_err(io_error)?;
    temporary
        .persist(destination)
        .map_err(|e| io_error(e.error))?;
    Ok(())
}
