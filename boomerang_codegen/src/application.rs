//! Register application components once. Lower each placement once and borrow its image for rendering.

use crate::{
    coordination, render, CompilationError, DeploymentConfiguration, DiagnosticCode,
    PayloadExports, PortableOptions, Stage, TargetContext,
};
use boomerang_builder::{
    compiler::{local::OwnedLocalSchedule, *},
    ComponentDescriptor,
};
use boomerang_runtime_types::{binding::DescriptorFingerprint, image::CoordinationProjection};
use std::collections::{btree_map::Entry, BTreeMap};

/// Topology and component registrations shared across deployment configurations.
#[derive(Debug)]
pub struct CodegenInput {
    /// Owned target-neutral application structure supplied to builder resolution.
    topology: ApplicationTopology,
    /// Owned canonical host descriptors keyed by implementation identity.
    catalog: ImplementationCatalog,
    /// Optional restriction on the target that supplies a payload export.
    targets: BTreeMap<ImplementationId, TargetTriple>,
    /// Rust payload export paths kept outside semantic resolution.
    pub(crate) exports: BTreeMap<ImplementationId, PayloadExports>,
    /// Explicit mapping from stable component-instance identity to registered implementation identity.
    selections: ImplementationBindings,
    /// Expected payload contracts for generated target checks.
    pub(crate) fingerprints: BTreeMap<ImplementationId, DescriptorFingerprint>,
}

impl CodegenInput {
    /// Take ownership of the authored topology before selecting any placement.
    pub fn new(topology: ApplicationTopology) -> Self {
        Self {
            topology,
            catalog: ImplementationCatalog::new(),
            exports: BTreeMap::new(),
            targets: BTreeMap::new(),
            selections: ImplementationBindings::default(),
            fingerprints: BTreeMap::new(),
        }
    }

    /// Attach resolved membership without replacing the selected implementations.
    pub(crate) fn place(&mut self, plan: Placement) -> Result<(), CompilationError> {
        if !plan.belongs_to(&self.topology) {
            return Err(CompilationError::resolve(
                ResolveError::ForeignHandle,
                "deployment",
            ));
        }
        self.topology = plan.into_parts().0;
        Ok(())
    }

    /// Retain configured implementations and typed target paths across placements.
    /// Roots supply literals or target factories. Parents supply child configurations.
    pub fn from_authored(
        graph: impl Into<boomerang_builder::authoring::AuthoredApplication>,
    ) -> anyhow::Result<Self> {
        Self::from_authored_in(graph, "crate")
    }

    /// Resolve the shared module tree under a library path in the generated binary.
    /// For example, `"deployment"` maps `components::Source` to `deployment::components::Source`.
    pub fn from_authored_in(
        graph: impl Into<boomerang_builder::authoring::AuthoredApplication>,
        root: &str,
    ) -> anyhow::Result<Self> {
        use anyhow::{ensure, Context};
        use boomerang_builder::authoring::AuthoredApplication;
        let AuthoredApplication {
            topology,
            catalog,
            selections,
            mut bindings,
        } = graph.into();
        let mut app = Self::new(topology);
        app.catalog = catalog;
        for selection in selections {
            let id = selection.component();
            let implementation = selection.implementation();
            let Some(binding) = bindings.remove(id) else {
                anyhow::bail!("missing target initializer for {id}. Use #[init] and collect target metadata with ApplicationBuilder::with_bounds")
            };
            let value = render::authored::config_expression(binding.config, root, id)?;
            let path = render::authored::state_path(root, binding.module, binding.state);
            let slot = match app.exports.entry(implementation.clone()) {
                Entry::Vacant(entry) => {
                    let mut export = PayloadExports::new(&path)?;
                    export.authored = Some(crate::AuthoredExport {
                        facade: syn::parse_str(binding.facade)?,
                        configs: BTreeMap::new(),
                        senders: BTreeMap::new(),
                    });
                    entry.insert(export)
                }
                Entry::Occupied(entry) => {
                    ensure!(
                        entry
                            .get()
                            .path
                            .segments
                            .iter()
                            .map(|s| s.ident.to_string())
                            .eq(path.split("::")),
                        "conflicting target modules for {implementation}"
                    );
                    entry.into_mut()
                }
            };
            slot.authored
                .as_mut()
                .context("missing typed target")?
                .configs
                .insert(id.clone(), value);
            app.select(id.clone(), implementation.clone())?;
        }
        Ok(app)
    }

    /// Select a nonblocking target function for an authored physical sender.
    ///
    /// The target function takes `(ExecutionEpoch, ActionIndex, T)` and returns
    /// `Result<(), T>`. It must reject stale epochs and return unaccepted values.
    /// Action indices belong to the selected Enclave. Bind a separate transport
    /// for each Enclave when a deployment uses several admission domains.
    pub fn bind_physical_sender(
        &mut self,
        component: &ComponentInstanceId,
        action: &str,
        function: &str,
    ) -> anyhow::Result<()> {
        use anyhow::Context;
        let implementation = self
            .selections
            .iter()
            .find(|s| s.component() == component)
            .with_context(|| format!("unknown sender instance {component}"))?
            .implementation();
        let descriptor = self
            .catalog
            .get(implementation)
            .with_context(|| format!("unregistered implementation {implementation}"))?;
        let slot = descriptor.reactor_slots().iter()
            .filter_map(|r| r.capabilities.as_ref())
            .flat_map(|r| &r.actions)
            .find(|slot| {
                matches!(slot.path().segments().last(), Some(StablePathSegment::Name(name)) if name.as_ref() == action)
            })
            .with_context(|| format!("no physical sender requested for {component}/{action}"))?;
        let target = self
            .exports
            .get_mut(implementation)
            .and_then(|e| e.authored.as_mut())
            .context("physical senders require an authored initializer")?;
        let Entry::Vacant(entry) = target.senders.entry((component.clone(), slot.clone())) else {
            anyhow::bail!("duplicate physical sender for {component}/{action}");
        };
        entry.insert(syn::parse_str(function)?);
        Ok(())
    }

    /// Register one implementation and its target-side payload path.
    pub fn register(
        &mut self,
        implementation: ImplementationId,
        descriptor: ComponentDescriptor,
        payload: PayloadExports,
    ) -> Result<(), CompilationError> {
        match self.exports.entry(implementation.clone()) {
            Entry::Vacant(entry) => {
                self.fingerprints
                    .insert(implementation.clone(), descriptor.fingerprint());
                self.catalog.insert(implementation, descriptor);
                entry.insert(payload);
                Ok(())
            }
            Entry::Occupied(_) => Err(CompilationError::new(
                Stage::Registration,
                DiagnosticCode::DuplicateRegistration,
                format!("duplicate implementation '{implementation}'"),
            )
            .implementation(&implementation)),
        }
    }

    /// Register a payload export available only on a specific member target.
    pub fn register_for_target(
        &mut self,
        id: ImplementationId,
        descriptor: ComponentDescriptor,
        payload: PayloadExports,
        target: TargetTriple,
    ) -> Result<(), CompilationError> {
        self.register(id.clone(), descriptor, payload)?;
        self.targets.insert(id, target);
        Ok(())
    }

    /// Select an implementation for a handle from this application.
    pub fn select_instance<P>(
        &mut self,
        instance: &Instance<P>,
        implementation: ImplementationId,
    ) -> Result<(), CompilationError> {
        if !instance.belongs_to(&self.topology) {
            return Err(CompilationError::resolve(
                ResolveError::ForeignHandle,
                "application",
            ));
        }
        self.select(instance.id().clone(), implementation)
    }

    /// Select a registered implementation for one component instance.
    pub fn select(
        &mut self,
        component: ComponentInstanceId,
        implementation: ImplementationId,
    ) -> Result<(), CompilationError> {
        self.selections
            .insert(ImplementationBinding::new(component, implementation))
            .map_err(|duplicate| {
                let component = duplicate.component();
                CompilationError::new(
                    Stage::Registration,
                    DiagnosticCode::DuplicateSelection,
                    format!("duplicate selection for '{component}'"),
                )
                .component(component)
                .implementation(duplicate.implementation())
            })
    }

    /// Validate one placement against the shared application inputs.
    pub(crate) fn resolve(
        &self,
        config: DeploymentConfiguration,
    ) -> Result<(String, DeploymentResolution<'_>), CompilationError> {
        self.resolve_for(&self.topology, config, &self.selections)
    }

    /// Validate registrations against the graph with resolved membership.
    fn resolve_for<'a>(
        &'a self,
        graph: &'a ApplicationTopology,
        config: DeploymentConfiguration,
        selections: &'a ImplementationBindings,
    ) -> Result<(String, DeploymentResolution<'a>), CompilationError> {
        for selection in selections.iter() {
            let implementation = selection.implementation();
            let component = selection.component();
            if !self.catalog.contains_key(implementation) {
                return Err(CompilationError::new(Stage::Registration, DiagnosticCode::MissingRegistration,
                    format!("component '{component}' selects unregistered implementation '{implementation}'"))
                    .deployment(&config.name).component(component).implementation(implementation));
            }
        }
        let resolved = DeploymentResolution::borrowed(
            graph,
            &self.catalog,
            selections,
            config.placements,
            config.federates,
            config.coordination,
            config.boundaries,
        )
        .map_err(|e| CompilationError::resolve(e, &config.name))?;
        for (id, reactor) in graph.reactors() {
            let Some(binding) = resolved.binding(reactor.component()) else {
                continue;
            };
            let Some(required) = self.targets.get(binding.implementation()) else {
                continue;
            };
            let selected = graph
                .membership(id)
                .and_then(|m| m.placement_group())
                .and_then(|group| resolved.placement(group))
                .and_then(|p| resolved.federate(p.federate()));
            if selected.map(|f| f.target()) != Some(required) {
                return Err(CompilationError::new(
                    Stage::Registration,
                    DiagnosticCode::TargetMismatch,
                    format!("export '{}' requires {required}", binding.implementation()),
                )
                .component(binding.component())
                .implementation(binding.implementation())
                .deployment(&config.name));
            }
        }
        Ok((config.name, resolved))
    }

    /// Lower one deployment. Every artifact borrows the same image and scheduling policies.
    pub fn compile_portable<'a>(
        &'a self,
        config: DeploymentConfiguration,
        options: &'a PortableOptions,
    ) -> Result<PortableDeployment<'a>, CompilationError> {
        self.lower(config, None, options)
    }

    /// Compile a typed placement with the Cargo target as the fallback for each member.
    pub fn compile_deployment<'a>(
        &'a self,
        plan: &'a Placement,
        target: &TargetTriple,
        options: &'a PortableOptions,
    ) -> Result<PortableDeployment<'a>, CompilationError> {
        if !plan.belongs_to(&self.topology) {
            return Err(CompilationError::resolve(
                ResolveError::ForeignHandle,
                "deployment",
            ));
        }
        self.lower(
            crate::hosted::typed_configuration(plan, target)?,
            Some(plan),
            options,
        )
    }

    /// Resolve an omitted selection only when one registered export matches the contract and target.
    fn defaults(
        &self,
        plan: &Placement,
        config: &DeploymentConfiguration,
    ) -> Result<ImplementationBindings, CompilationError> {
        let mut selected = self.selections.clone();
        let graph = plan.topology();
        let explicit = self
            .selections
            .iter()
            .map(|b| b.component())
            .collect::<std::collections::BTreeSet<_>>();
        let mut visited = std::collections::BTreeSet::new();
        for (id, reactor) in graph.reactors() {
            let component = reactor.component();
            if explicit.contains(component) || !visited.insert(component) {
                continue;
            }
            let declaration = graph.component(component).expect("validated graph");
            let target = graph
                .membership(id)
                .and_then(|m| m.placement_group())
                .and_then(|group| {
                    config
                        .placements
                        .iter()
                        .find(|p| p.placement_group() == group)
                })
                .and_then(|p| config.federates.iter().find(|f| f.id() == p.federate()))
                .map(|f| f.target());
            let mut candidates = self.catalog.iter().filter(|(key, descriptor)| {
                descriptor.contract_id() == declaration.contract()
                    && descriptor.contract_version() == declaration.contract_version()
                    && self
                        .targets
                        .get(*key)
                        .is_none_or(|required| Some(required) == target)
            });
            let Some((implementation, _)) = candidates.next() else {
                return Err(CompilationError::new(
                    Stage::Registration,
                    DiagnosticCode::MissingRegistration,
                    format!("no matching target export for '{component}'"),
                )
                .component(component)
                .deployment(&config.name));
            };
            if candidates.next().is_some() {
                return Err(CompilationError::new(
                    Stage::Registration,
                    DiagnosticCode::DuplicateSelection,
                    format!("ambiguous target exports for '{component}', select an implementation"),
                )
                .component(component)
                .deployment(&config.name));
            }
            selected
                .insert(ImplementationBinding::new(
                    component.clone(),
                    implementation.clone(),
                ))
                .expect("unselected component");
        }
        Ok(selected)
    }

    /// Lower all members once and retain the placement for publication checks.
    fn lower<'a>(
        &'a self,
        config: DeploymentConfiguration,
        plan: Option<&'a Placement>,
        options: &'a PortableOptions,
    ) -> Result<PortableDeployment<'a>, CompilationError> {
        options
            .validate()
            .map_err(|e| CompilationError::new(Stage::Lower, DiagnosticCode::InvalidInput, e))?;
        let selections;
        let (name, resolved) = match plan {
            Some(plan) => {
                selections = self.defaults(plan, &config)?;
                self.resolve_for(plan.topology(), config, &selections)?
            }
            None => self.resolve(config)?,
        };
        let (image, companions) = resolved
            .lower_portable(options)
            .map_err(|e| CompilationError::lower(e, &name))?;
        Ok(PortableDeployment {
            name,
            image,
            companions,
            plan,
            application: self,
            options,
        })
    }
}

/// One validated deployment with a schedule for every Enclave in canonical order.
pub struct PortableDeployment<'a> {
    /// Original owner for typed member selection.
    plan: Option<&'a Placement>,
    /// Deployment label for diagnostics.
    name: String,
    /// Validated image shared by all members and the coordinator.
    pub(crate) image: OwnedCompiledDeployment,
    /// One schedule per Enclave, indexed by the global image.
    pub(crate) companions: Vec<OwnedLocalSchedule>,
    /// Payload exports and fingerprints for the selected components.
    application: &'a CodegenInput,
    /// Policies used to construct the matching schedules.
    options: &'a PortableOptions,
}

/// Additional definitions selected for one generated member.
#[derive(Clone, Copy)]
pub(crate) enum MemberOutput<'a> {
    /// Platform-independent bindings and optional resource measurements.
    Portable(Option<&'a syn::Path>),
    /// Portable bindings plus the hosted TCP runner implementation.
    Hosted,
    /// Local deployment with a native lease pool.
    HostedLocal,
}

/// Member selection for typed plans and low-level deployment configurations.
#[derive(Clone, Copy)]
pub enum Member<'a> {
    /// Stable name for a low-level configuration.
    Named(&'a str),
    /// Handle issued by the deployment builder.
    Typed(&'a FederateHandle),
}
impl<'a> From<&'a str> for Member<'a> {
    fn from(value: &'a str) -> Self {
        Self::Named(value)
    }
}
impl<'a> From<&'a FederateHandle> for Member<'a> {
    fn from(value: &'a FederateHandle) -> Self {
        Self::Typed(value)
    }
}

impl PortableDeployment<'_> {
    /// Reject foreign handles before Cargo opens or removes any artifact.
    pub(crate) fn member_name<'m>(&self, member: Member<'m>) -> Result<&'m str, CompilationError> {
        match (self.plan, member) {
            (None, Member::Named(name)) => Ok(name),
            (Some(plan), Member::Typed(handle)) if plan.contains(handle) => {
                Ok(handle.id().as_str())
            }
            _ => Err(CompilationError::resolve(
                ResolveError::ForeignHandle,
                &self.name,
            )),
        }
    }

    /// Generate source for a single member. Only that member must match the target.
    pub fn generate_federate<'m>(
        &self,
        member: impl Into<Member<'m>>,
        target: &TargetContext,
    ) -> Result<String, CompilationError> {
        self.render_member(
            self.member_name(member.into())?,
            target,
            MemberOutput::Portable(None),
        )
    }

    /// Generate a member for the hosted Federate runner.
    ///
    /// Each Enclave needs a logical route. Local and network routes support positive delay.
    /// Each local cycle and each cycle between Federates needs positive total delay.
    /// Use [`Self::generate_federate`] for platform-independent definitions.
    pub fn generate_hosted_federate<'m>(
        &self,
        member: impl Into<Member<'m>>,
        target: &TargetContext,
    ) -> Result<String, CompilationError> {
        self.render_member(
            self.member_name(member.into())?,
            target,
            MemberOutput::Hosted,
        )
    }

    /// Generate a local deployment with compiler-sized native lease storage.
    pub fn generate_hosted_local<'m>(
        &self,
        member: impl Into<Member<'m>>,
        target: &TargetContext,
    ) -> Result<String, CompilationError> {
        self.render_member(
            self.member_name(member.into())?,
            target,
            MemberOutput::HostedLocal,
        )
    }

    /// Generate target-independent RTI tables from this deployment.
    pub fn generate_coordination(&self) -> Result<String, CompilationError> {
        coordination::render_definitions(&self.image)
            .and_then(render::format_rust)
            .map_err(|e| CompilationError::render(e, &self.name))
    }

    /// Render the selected Enclaves with optional resource measurements.
    pub(crate) fn render_member(
        &self,
        member: &str,
        target: &TargetContext,
        output: MemberOutput<'_>,
    ) -> Result<String, CompilationError> {
        let slice = member_slice(&self.image, member, target, &self.name)?;
        let span = slice.enclave_range();
        let selected =
            &self.companions[span.start()..span.checked_end().expect("validated Enclave range")];
        let distributed = is_distributed(&self.image).then_some(&self.image);
        let adapter = match output {
            MemberOutput::Portable(_) => None,
            MemberOutput::HostedLocal => {
                if distributed.is_some() {
                    return Err(CompilationError::render(
                        anyhow::anyhow!("hosted local generation requires a local placement"),
                        &self.name,
                    ));
                }
                let slots = self.options.payload_slots as usize;
                Some(quote::quote! {
                    /// Local deployment sized for the compiler-selected payload capacity.
                    pub type HostedParts = DeploymentParts<::boomerang_hosted::NativeLeaseStorage<#slots>>;
                })
            }
            MemberOutput::Hosted => Some(
                render::portable::hosted(&self.image, &slice, &self.application.exports)
                    .map_err(|e| CompilationError::render(e, &self.name))?,
            ),
        };
        let mut tokens = render::portable::render(
            &slice,
            &self.application.fingerprints,
            &self.application.exports,
            self.options,
            selected,
            distributed,
            output,
        )
        .map_err(|e| CompilationError::render(e, &self.name))?;
        if let Some(image) = distributed {
            tokens.extend(
                coordination::render_definitions(image)
                    .map_err(|e| CompilationError::render(e, &self.name))?,
            );
        }
        tokens.extend(adapter);
        render::format_rust(tokens).map_err(|e| CompilationError::render(e, &self.name))
    }
}

/// Check the validated projection before emitting network definitions.
pub(crate) fn is_distributed(image: &OwnedCompiledDeployment) -> bool {
    image
        .with_coordination(|projection| matches!(projection, CoordinationProjection::CentralRti(_)))
}

/// Select the member at the artifact boundary, where its target is known.
pub(crate) fn member_slice<'a>(
    image: &'a OwnedCompiledDeployment,
    member: &str,
    target: &TargetContext,
    name: &str,
) -> Result<FederateSlice<'a>, CompilationError> {
    let selected = image
        .federates()
        .iter()
        .find(|(_, f)| f.id().as_str() == member)
        .map(|(index, f)| (index, f.target()));
    let index = target.check_member(member, selected, name)?;
    image.federate_slice(index).map_err(|e| {
        CompilationError::new(Stage::Render, DiagnosticCode::Render, e.to_string())
            .deployment(name)
            .cause(e)
    })
}
