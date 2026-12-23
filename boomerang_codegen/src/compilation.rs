//! Compilation requests and target configuration.

use crate::{
    render::{self, BindingConfiguration},
    *,
};
use boomerang_builder::{compiler::*, ComponentDescriptor};
use std::collections::BTreeMap;

/// Explicit deployment choices shared by independently compiled application packages.
#[derive(Clone, Debug)]
pub struct DeploymentConfiguration {
    /// Deployment label attached to compilation diagnostics.
    pub name: String,
    /// Assignments from stable placement-group identities to stable federate identities.
    pub placements: Vec<PlacementAssignment>,
    /// Target, runtime backend, and recovery policy for each stable federate identity.
    pub federates: Vec<FederateConfig>,
    /// Local or distributed coordination policy validated by the builder.
    pub coordination: CoordinationSelection,
    /// Bindings from stable logical boundary identities to deployment transport capabilities.
    pub boundaries: Vec<BoundaryBinding>,
}
/// Builder-owned topology and resolved implementation selections. No discovery policy.
pub struct DeploymentInputs {
    /// Target-neutral application structure in stable component and slot identities.
    pub topology: ApplicationTopology,
    /// Explicit deployment policy applied during builder resolution.
    pub configuration: DeploymentConfiguration,
    /// Owned structural descriptors stored once per implementation identity.
    pub catalog: ImplementationCatalog,
    /// Component-instance selections containing only catalog identities.
    pub bindings: Vec<ImplementationBinding>,
}
impl DeploymentInputs {
    /// Compile target-neutral central RTI definitions from explicit deployment inputs.
    ///
    /// Builder validation and lowering own deployment semantics.
    /// Boundary hashing uses the endpoint contracts retained by lowering.
    /// This API selects no member target. The RTI package owns its target and toolchain.
    /// Local coordination returns a render-stage error.
    pub fn compile_coordination(self) -> Result<CoordinationCompilationOutput, CompilationError> {
        self.compile_portable_coordination(&PortableOptions::default())
    }
    /// Generate the coordinator from the same portable lowering and policies as its members.
    pub fn compile_portable_coordination(
        self,
        options: &PortableOptions,
    ) -> Result<CoordinationCompilationOutput, CompilationError> {
        options
            .validate()
            .map_err(|e| CompilationError::new(Stage::Lower, DiagnosticCode::InvalidInput, e))?;
        let name = self.configuration.name.clone();
        let (image, _) = self.lower_portable(options)?;
        let tokens = coordination::render_definitions(&image)
            .map_err(|e| CompilationError::render(e, &name))?;
        let source = render::format_rust(tokens).map_err(|e| CompilationError::render(e, &name))?;
        Ok(CoordinationCompilationOutput { image, source })
    }

    /// Use the builder's canonical semantic validation, lowering, and image validation.
    pub fn lower(self) -> Result<OwnedCompiledDeployment, CompilationError> {
        let name = self.configuration.name.clone();
        self.resolve()?
            .lower()
            .map_err(|e| CompilationError::lower(e, &name))
    }

    /// Resolve portable policies before the builder constructs execution levels.
    fn lower_portable(
        self,
        options: &PortableOptions,
    ) -> Result<
        (
            OwnedCompiledDeployment,
            Vec<boomerang_builder::compiler::local::OwnedLocalSchedule>,
        ),
        CompilationError,
    > {
        let name = self.configuration.name.clone();
        self.resolve()?
            .lower_portable(options)
            .map_err(|e| CompilationError::lower(e, &name))
    }

    /// Resolve component bindings and placement against the deployment configuration.
    fn resolve(self) -> Result<ResolvedDeployment, CompilationError> {
        let config = self.configuration;
        ResolvedDeployment::new(
            self.topology,
            self.catalog,
            self.bindings,
            config.placements,
            config.federates,
            config.coordination,
            config.boundaries,
        )
        .map_err(|e| CompilationError::resolve(e, &config.name))
    }
}
/// Target facts supplied by the caller; never inferred from host `cfg!` values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetContext {
    /// Application target triple checked against the selected federate's configured target.
    triple: TargetTriple,
    /// Captured `CARGO_CFG_*` names and values retained without host-side interpretation.
    cfg: BTreeMap<String, String>,
}
impl TargetContext {
    pub fn new(triple: impl AsRef<str>) -> Result<Self, CompilationError> {
        let triple = TargetTriple::new(triple.as_ref()).map_err(|e| {
            CompilationError::new(Stage::Target, DiagnosticCode::InvalidInput, e.to_string())
                .cause(e)
        })?;
        Ok(Self {
            triple,
            cfg: BTreeMap::new(),
        })
    }
    pub fn triple(&self) -> &TargetTriple {
        &self.triple
    }
    /// Validate a member from either a configuration or a compiled deployment.
    pub(crate) fn check_member<T>(
        &self,
        member: &str,
        selected: Option<(T, &TargetTriple)>,
        name: &str,
    ) -> Result<T, CompilationError> {
        let (key, target) = selected.ok_or_else(|| {
            CompilationError::new(
                Stage::Target,
                DiagnosticCode::MissingTarget,
                format!("missing federate '{member}'"),
            )
            .deployment(name)
        })?;
        if target != self.triple() {
            return Err(CompilationError::new(
                Stage::Target,
                DiagnosticCode::TargetMismatch,
                format!(
                    "federate '{member}' targets '{target}' but target context is '{}'",
                    self.triple()
                ),
            )
            .deployment(name));
        }
        Ok(key)
    }

    /// Captured `CARGO_CFG_*` facts. Interpretation remains the application's policy.
    pub fn cfg(&self) -> &BTreeMap<String, String> {
        &self.cfg
    }
    #[cfg(feature = "cargo-build")]
    /// Attach the target configuration values from Cargo.
    pub(crate) fn with_cfg(mut self, cfg: BTreeMap<String, String>) -> Self {
        self.cfg = cfg;
        self
    }
}
/// Explicit pure compilation request. Registration and selection are separate operations.
#[derive(Debug)]
pub struct Compilation {
    /// Registrations shared by both generation paths.
    application: Application,
    /// Explicit deployment choices shared by all federates in the compiled image.
    configuration: DeploymentConfiguration,
    /// Stable identity of the federate selected for Rust source generation.
    federate: FederateId,
    /// Caller-supplied target facts checked before builder lowering.
    target: TargetContext,
    /// Application-installed runtime capabilities used by the generated binding constructor.
    bindings: BindingConfiguration,
    /// Concrete application alias selected for post-link measurement.
    resource_manifest: Option<PayloadExports>,
}
/// Owned validated deployment image and target-neutral coordination source.
#[derive(Debug)]
pub struct CoordinationCompilationOutput {
    /// Complete validated deployment image used by the mechanical RTI projection.
    pub image: OwnedCompiledDeployment,
    /// Formatted coordination tables and wire definitions without payload bindings or execution.
    pub source: String,
}
impl Compilation {
    /// Compile a single local Federate from a validated placement plan.
    pub fn local(plan: DeploymentPlan, target: TargetContext) -> Result<Self, CompilationError> {
        Self::local_with(plan, target, None)
    }

    /// Bind a configured application to a local plan before Cargo source publication.
    pub fn local_application(
        application: Application,
        plan: DeploymentPlan,
        target: TargetContext,
    ) -> Result<Self, CompilationError> {
        Self::local_with(plan, target, Some(application))
    }

    /// Prepare a single-Federate compilation with optional application registrations.
    fn local_with(
        plan: DeploymentPlan,
        target: TargetContext,
        application: Option<Application>,
    ) -> Result<Self, CompilationError> {
        let member = plan.local_member().ok_or_else(|| {
            CompilationError::new(
                Stage::Target,
                DiagnosticCode::InvalidInput,
                "expected a single local Federate",
            )
        })?;
        let configuration = crate::hosted::typed_configuration(&plan, target.triple())?;
        let application = match application {
            Some(mut app) => {
                app.place(plan)?;
                app
            }
            None => Application::new(plan.into_parts().0),
        };
        Ok(Self {
            application,
            configuration,
            federate: member.id().clone(),
            target,
            bindings: BindingConfiguration::default(),
            resource_manifest: None,
        })
    }

    pub fn new(
        topology: ApplicationTopology,
        configuration: DeploymentConfiguration,
        federate: FederateId,
        target: TargetContext,
    ) -> Self {
        Self {
            application: Application::new(topology),
            configuration,
            federate,
            target,
            bindings: BindingConfiguration::default(),
            resource_manifest: None,
        }
    }
    /// Emit measurements for a concrete application alias, such as `crate::Application`.
    ///
    /// Use this same alias for construction. Host tooling owns budget enforcement.
    pub fn with_resource_manifest(
        mut self,
        application_type: &str,
    ) -> Result<Self, CompilationError> {
        let path = syn::parse_str::<syn::Path>(application_type).map_err(|e| {
            CompilationError::new(
                Stage::Registration,
                DiagnosticCode::InvalidInput,
                e.to_string(),
            )
        })?;
        if path
            .segments
            .iter()
            .any(|segment| !matches!(segment.arguments, syn::PathArguments::None))
        {
            return Err(CompilationError::new(
                Stage::Registration,
                DiagnosticCode::InvalidInput,
                "resource manifest requires a concrete application alias",
            ));
        }
        self.resource_manifest = Some(PayloadExports {
            path,
            authored: None,
        });
        Ok(self)
    }
    #[cfg(feature = "cargo-build")]
    /// Check whether the request includes a resource manifest.
    pub(crate) fn resource_manifest_enabled(&self) -> bool {
        self.resource_manifest.is_some()
    }
    pub fn target(&self) -> &TargetContext {
        &self.target
    }
    /// Configure capability source keys and whether the application installs a manual clock.
    /// Distributed mode is derived from deployment coordination; the application owns startup.
    pub fn binding_configuration(&mut self, configuration: BindingConfiguration) {
        self.bindings = configuration;
    }
    /// Register an implementation for the selected deployment.
    pub fn register(
        &mut self,
        implementation: ImplementationId,
        descriptor: ComponentDescriptor,
        payload: PayloadExports,
    ) -> Result<(), CompilationError> {
        self.application
            .register(implementation, descriptor, payload)
            .map_err(|error| error.deployment(&self.configuration.name))
    }

    /// Select the implementation for one component.
    pub fn select(
        &mut self,
        component: ComponentInstanceId,
        implementation: ImplementationId,
    ) -> Result<(), CompilationError> {
        self.application
            .select(component, implementation)
            .map_err(|error| error.deployment(&self.configuration.name))
    }

    /// Access the registered application independently of the selected deployment.
    pub fn application(&self) -> &Application {
        &self.application
    }

    /// Compile the selected member with default portable storage and scheduling policies.
    pub fn compile(self) -> Result<PortableCompilationOutput, CompilationError> {
        self.compile_portable(PortableOptions::default())
    }

    /// Compile local deployment parts or one distributed Federate.
    pub fn compile_portable(
        self,
        options: PortableOptions,
    ) -> Result<PortableCompilationOutput, CompilationError> {
        self.bindings.validate_services()?;
        self.validate_target()?;
        let deployment = self
            .application
            .compile_portable(self.configuration, &options)?;
        let source = deployment.render_member(
            self.federate.as_str(),
            &self.target,
            crate::application::MemberOutput::Portable(
                self.resource_manifest.as_ref().map(|alias| &alias.path),
            ),
        )?;
        Ok(PortableCompilationOutput {
            image: deployment.image,
            source,
            companions: deployment.companions,
            options,
        })
    }

    /// Reject invalid single-artifact requests before lowering.
    fn validate_target(&self) -> Result<(), CompilationError> {
        let selected = self
            .configuration
            .federates
            .iter()
            .find(|f| f.id() == &self.federate)
            .map(|f| ((), f.target()));
        self.target
            .check_member(self.federate.as_str(), selected, &self.configuration.name)
    }
}

/// Builder-owned replacement compilation options.
pub use boomerang_builder::compiler::local::PortableOptions;

/// Owned canonical deployment and explicitly selected replacement source.
#[derive(Debug)]
pub struct PortableCompilationOutput {
    /// Canonical validated deployment.
    pub image: OwnedCompiledDeployment,
    /// Replacement application definitions.
    pub source: String,
    /// Host-owned policy tables over the canonical Enclave domain.
    pub companions: Vec<boomerang_builder::compiler::local::OwnedLocalSchedule>,
    /// Options selected for generated storage and scheduling policies.
    pub options: PortableOptions,
}
