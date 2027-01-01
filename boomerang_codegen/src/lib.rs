//! Compile explicit Boomerang deployments into Rust scheduler tables and typed payload bindings.
//!
//! [`Compilation`] uses `boomerang_builder` for semantic validation and lowering.
//! The application supplies topology, deployment configuration, target facts, and implementation selections.
//! The compiler performs no package discovery, environment access, filesystem access, or process execution.
//!
//! # Share an application between hosted execution and Cargo
//!
//! Import `boomerang::prelude::*` in the shared component module.
//! Use the same reactor declarations, reaction methods and topology function in both builds.
//! The hosted executable enables `boomerang/hosted` and starts with `ApplicationBuilder::immediate`.
//! The build script enables `boomerang/builder` and starts with `ApplicationBuilder::with_bounds`.
//! Pass the finished graph to [`CodegenInput::from_authored`] for components in the target crate.
//! Use [`CodegenInput::from_authored_in`] for components in a separate library.
//! Both paths retain the selected implementations and child configurations.
//!
//! Use [`Compilation::local_application`] for a local schedule.
//! Use [`CodegenInput::compile_deployment`] for explicit placements.
//! Enable `cargo-build` on the build dependency to publish artifacts in Cargo's `OUT_DIR`.
//! Use Cargo resolver 2 or newer to isolate build dependencies.
//! On portable targets, disable the default features of `boomerang` and enable `portable`.
//! See `examples/deployment` for the member, transport and scheduler dependencies.
//!
//! # Explicit descriptor compilation
//!
//! [`HostedDeployment`] derives placements and network bindings from Enclave assignments.
//! [`DeploymentConfiguration`] supplies the deployment name, placements, federate configurations, coordination selection, and boundary bindings.
//! Register each implementation with [`Compilation::register`].
//! Use [`register_component!`] only for modules that follow its namespace convention.
//! Supply its host descriptor and target payload module path independently.
//! Select an implementation for every component instance with [`Compilation::select`].
//! Multiple instances can select the same registration.
//! Duplicate registrations and selections return errors without replacing existing entries.
//! Registration order does not affect output.
//! The builder validates component contracts and versions.
//!
//! [`Compilation::compile`] returns an owned validated deployment image and Rust source for the selected federate.
//! Builder construction validates the complete immutable image once. Backends must not repeat root validation.
//! The selected federate's configured target must equal [`TargetContext::triple`].
//! The compiler never substitutes the host target.
//! For Cargo builds, pass the complete target context from `CargoBuild::target`, including captured `CARGO_CFG_*` facts.
//!
//! [`PayloadExports::new`] accepts a Rust module path without generic arguments, expressions, macros, or trailing source.
//! Invalid paths fail during host generation.
//! One generated assertion per selected implementation compares metadata and target payload descriptor fingerprints.
//! The fingerprint includes the macro ABI version; emitters must retain this compatibility check.
//! Missing target exports and incompatible payloads fail during target compilation.
//! Each reaction binding associates its image-owned `BindingSlotIndex` directly with a payload adapter export.
//! This compiler retains instance indices, routes, and initializer capability mappings.
//! The application owns its topology, descriptors and component selections.
//! Each deployment borrows these inputs during resolution and lowering.
//! Registration records the expected descriptor fingerprints.
//! Rendering uses these fingerprints and payload paths without descriptor access.
//! Component selections contain catalog identities, and Rust export paths stay in a codegen side table.
//! Lowering resolves initializer actions to descriptor-local payload slots and image-owned action indices.
//! Rendering must consume this plan without descriptor or action-row reconstruction.
//! Reused exports require separate instance storage.
//!
//! ```
//! use boomerang_codegen::{PayloadExports, TargetContext};
//!
//! let _payload = PayloadExports::new("crate::controller::__boomerang::payload")?;
//! assert!(PayloadExports::new("crate::controller::<u32>").is_err());
//! let target = TargetContext::new("aarch64-unknown-linux-gnu")?;
//! assert_eq!(target.triple().as_str(), "aarch64-unknown-linux-gnu");
//! # Ok::<(), boomerang_codegen::CompilationError>(())
//! ```
//!
//! [`DeploymentInputs::lower`] accepts resolved implementation bindings for callers that already perform selection.
//! The [`render`] module uses validated images, expected fingerprints, payload paths, and explicit [`render::BindingConfiguration`].
//!
//! # Build script
//!
//! Enable `cargo-build` for this integration.
//! The following fragment assumes application-defined topology, configuration, component instances, and implementation identifiers:
//!
//! ```rust,ignore
//! use boomerang_codegen::{cargo_build::CargoBuild, Compilation, register_component};
//!
//! let mut cargo = CargoBuild::from_env()?;
//! cargo.track_file("declaration.rs")?;
//! cargo.track_file("topology.rs")?;
//! cargo.track_env("APP_VARIANT")?;
//! let mut compilation = Compilation::new(
//!     topology(), deployment_configuration(cargo.target().triple()),
//!     selected_federate, cargo.target().clone(),
//! );
//! let implementation = register_component!(
//!     compilation, "controller", metadata = controller, payload = crate::controller
//! )?;
//! compilation.select(first_instance, implementation.clone())?;
//! compilation.select(second_instance, implementation)?;
//! cargo.output_file("controller.rs")?.compile(compilation, &mut std::io::stdout())?;
//! ```
//!
//! `CargoBuild::from_env` requires `TARGET` and `OUT_DIR`.
//! It captures all supplied `CARGO_CFG_*` values.
//! `from_values` and `from_context` accept explicit inputs without changes to the process environment.
//! Declare every file or directory read for topology construction with `track_file`.
//! Declare every additional environment input with `track_env`.
//! Pass build-script stdout to `compile` to emit Cargo rerun directives for declared inputs and target facts.
//! Cargo tracks Rust source dependencies through its normal dependency rules.
//! Directive values must not contain newlines or NUL characters.
//! Environment names must be portable identifiers.
//!
//! `output_file("controller.rs")` selects `OUT_DIR/controller.rs` and its optional `controller-resources.x` linker fragment.
//! The default source filename is `boomerang.rs`. Each artifact owns its own files and publication temporaries.
//! It writes complete source to a temporary file in the same directory before atomic replacement.
//! Identical bytes preserve the final file's modification time.
//! On failure, the adapter removes prior final output.
//! If removal fails, it returns a publication error with the removal cause.
//! It preserves unrelated files and temporary files from interrupted earlier runs.
//! It replaces final symlinks without writing through them.
//! The adapter never invokes Cargo or maintains a compilation cache.
//!
//! # Post-link resource checks
//!
//! `Compilation::with_resource_manifest("crate::Application")` selects target measurement metadata.
//! Define that alias with concrete clock and signal types. Use it for application construction.
//! `CargoBuild::compile_portable` publishes the ELF information-section linker fragment automatically.
//!
//! Pure compilation consumers must retain `.boomerang.resources` with a non-loadable `INFO` linker section.
//! The inspector supports linked ELF and hosted Mach-O artifacts.
//! It rejects loadable ELF metadata.
//!
//! Run `cargo boomerang resources --artifact ARTIFACT --flash START:SIZE --ram START:SIZE` after the final link.
//! The command writes JSON to stdout. Failed budgets produce JSON and a nonzero exit status.
//! The Cargo tool owns artifact parsing and budget policy.
//!
//! Missing board regions leave physical memory bounds unchecked. Total stack bounds require separate evidence.
//!
//! # Portable distributed artifacts
//!
//! [`CodegenInput::from_authored`] imports registrations and selections from the shared graph.
//! For explicit descriptors, register components on one [`CodegenInput`] and use [`CodegenInput::select_instance`].
//! Use [`CodegenInput::compile_deployment`] for a typed plan. Pass its Federate handles to member generation.
//! Use [`CodegenInput::compile_portable`] for low-level configurations with named members.
//! Borrow the resulting [`PortableDeployment`] for each member and the coordinator.
//! Select the `postcard` payload codec.
//! Each member includes its own Enclave schedules and typed endpoints. All three artifact
//! roles use `boomerang_runtime_types`, `boomerang_federated` and `tinymap`.
//! Member storage preparation requires `boomerang_runtime`. It starts no network traffic.
//!
//! Use [`PortableDeployment::generate_hosted_federate`] to add `HostedParts` and the TCP runner bindings.
//! Enable the `federated` feature of `boomerang_hosted` in the member executable.
//! [`PortableDeployment::generate_federate`] keeps the generated member independent of hosted execution.
//!
//! # Diagnostics
//!
//! [`CompilationError`] exposes a [`Stage`], [`DiagnosticCode`], and [`Diagnostic`].
//! Context identifies the deployment and relevant component, implementation, or boundary when available.
//! [`std::error::Error::source`] retains original builder and I/O errors when available.
//!
//! ## Feature flags
#![doc = document_features::document_features!()]
#![deny(clippy::missing_docs_in_private_items)]

mod application;
#[cfg(feature = "cargo-build")]
pub mod cargo_build;
mod compilation;
pub mod coordination;
mod diagnostic;
mod hosted;
pub mod render;
pub use application::{CodegenInput, Member, PortableDeployment};
pub use compilation::*;
pub use diagnostic::*;
pub use hosted::HostedDeployment;

/// A parsed Rust module path to payload exports. This is not a semantic identity.
#[derive(Clone)]
pub struct PayloadExports {
    /// Parsed target-side Rust namespace used to reference concrete payload exports.
    pub(crate) path: syn::Path,
    /// Shared authoring contracts in place of explicit payload symbols.
    pub(crate) authored: Option<AuthoredExport>,
}

/// Target references for a component with shared authoring contracts.
#[derive(Clone)]
struct AuthoredExport {
    /// Rust path to the public authoring API.
    facade: syn::Path,
    /// Platform transports keyed by the exact instance and local action slot.
    senders: std::collections::BTreeMap<
        (
            boomerang_builder::compiler::ComponentInstanceId,
            boomerang_builder::ActionSlotId,
        ),
        syn::Path,
    >,
    /// Target configuration expressions by component instance.
    configs: std::collections::BTreeMap<boomerang_builder::compiler::ComponentInstanceId, String>,
}

impl PayloadExports {
    /// Parse a Cargo-native path such as `crate::controller::__boomerang::payload`.
    /// Generic arguments, expressions, macros, and trailing source are rejected.
    /// The namespace must export a `Payload` marker that implements
    /// `ComponentPayload`.
    pub fn new(path: impl AsRef<str>) -> Result<Self, CompilationError> {
        let path = path.as_ref();
        let parsed = syn::parse_str::<syn::Path>(path).ok().filter(|path| {
            !path.segments.is_empty()
                && path
                    .segments
                    .iter()
                    .all(|s| matches!(s.arguments, syn::PathArguments::None))
        });
        let path = parsed.ok_or_else(|| {
            CompilationError::new(
                Stage::Registration,
                DiagnosticCode::InvalidPayloadPath,
                format!("invalid payload export path '{path}'"),
            )
        })?;
        Ok(Self {
            path,
            authored: None,
        })
    }
}

impl std::fmt::Debug for PayloadExports {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use quote::ToTokens;
        f.debug_struct("PayloadExports")
            .field("path", &self.path.to_token_stream().to_string())
            .finish()
    }
}

/// Semantic implementation identity returned by [`register_component!`].
pub use boomerang_builder::compiler::ImplementationId;

/// Register host metadata with an explicit target component module path.
///
/// Returns a registration result containing the implementation identity for [`Compilation::select`].
/// The metadata path resolves in the host build. The payload path remains target-side tokens.
/// The host module must provide `__boomerang::metadata::descriptor()`.
/// The target module must export its callbacks under `__boomerang::payload`.
/// For other layouts, pass the descriptor and the exact callback path to [`Compilation::register`].
/// The macro evaluates the compilation and identity expressions once.
/// Validation returns [`CompilationError`] without returning from the enclosing function.
/// Identity errors retain their original cause through [`std::error::Error::source`].
/// Duplicate registrations retain the original registration and its diagnostic context.
///
/// ```rust,ignore
/// let implementation = boomerang_codegen::register_component!(
///     compilation, "sensor", metadata = sensor, payload = physical_input::sensor
/// )?;
/// compilation.select(sensor_instance, implementation)?;
/// ```
#[macro_export]
macro_rules! register_component {
    ($compilation:expr, $implementation:expr, metadata = $metadata:path, payload = $payload:path $(,)?) => {{
        (|| -> ::core::result::Result<$crate::ImplementationId, $crate::CompilationError> {
            let compilation = &mut $compilation;
            let implementation = $crate::ImplementationId::new($implementation)?;
            use $metadata as host_module;
            let payload = $crate::PayloadExports::new(::core::concat!(
                ::core::stringify!($payload),
                "::__boomerang::payload"
            ))?;
            compilation
                .register(
                    implementation.clone(),
                    host_module::__boomerang::metadata::descriptor(),
                    payload,
                )
                .map(|()| implementation)
        })()
    }};
}
