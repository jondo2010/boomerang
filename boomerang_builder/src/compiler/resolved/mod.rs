//! Canonical deployment selections resolved before image lowering.
//!
//! The implementation catalog owns one descriptor per implementation identity.
//! Component selections retain identities instead of descriptor copies.
//! Resolution accepts owned or borrowed application inputs.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Deref;

use super::{
    local::{OwnedLocalSchedule, PortableOptions},
    ApplicationTopology, BoundaryBinding, BoundaryId, CompileError, ComponentInstanceId,
    ContractId, CoordinationSelection, FederateConfig, FederateId, ImplementationBinding,
    ImplementationCatalog, ImplementationId, OwnedCompiledDeployment, PlacementAssignment,
    PlacementGroupId, ReactorId, StableEnclaveId,
};

mod placement;
pub(super) use placement::place_enclaves;
pub use placement::PlacementPlan;

#[cfg(test)]
mod tests;

/// Failure while resolving implementation and placement selections.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ResolveError {
    /// A typed handle did not originate in this graph or deployment.
    #[error("foreign topology or deployment handle")]
    ForeignHandle,
    /// A name or assignment conflicts with an earlier selection.
    #[error("invalid deployment selection: {0}")]
    InvalidSelection(String),
    /// A deployment name is invalid.
    #[error(transparent)]
    Identity(#[from] super::InvalidStableId),
    /// The selected placement breaks a structural constraint.
    #[error(transparent)]
    Layout(#[from] super::TopologyBuildError),
    /// More than one implementation was selected for a component.
    #[error("duplicate implementation binding for component `{component}`")]
    DuplicateComponentBinding {
        /// Component with multiple selections.
        component: ComponentInstanceId,
    },
    /// An implementation was selected for a component absent from the topology.
    #[error("implementation `{implementation}` targets unknown component `{component}`")]
    UnknownComponentBinding {
        /// Unknown component identity.
        component: ComponentInstanceId,
        /// Selected implementation identity.
        implementation: ImplementationId,
    },
    /// A component selects an implementation absent from the catalog.
    #[error("component `{component}` selects unregistered implementation `{implementation}`")]
    MissingImplementation {
        /// Component receiving the missing implementation.
        component: ComponentInstanceId,
        /// Implementation identity absent from the catalog.
        implementation: ImplementationId,
    },
    /// A topology component has no selected implementation.
    #[error("component `{component}` has no selected implementation")]
    MissingComponentBinding {
        /// Component missing its selection.
        component: ComponentInstanceId,
    },
    /// A selected descriptor does not satisfy the component contract.
    #[error(
        "implementation `{implementation}` provides contract `{provided}` version {provided_version} but component `{component}` requires `{required}` version {required_version}"
    )]
    ContractMismatch {
        /// Component receiving the incompatible implementation.
        component: ComponentInstanceId,
        /// Contract required by the topology.
        required: ContractId,
        /// Contract version required by the topology.
        required_version: u64,
        /// Contract provided by the descriptor.
        provided: ContractId,
        /// Contract version provided by the descriptor.
        provided_version: u64,
        /// Selected implementation identity.
        implementation: ImplementationId,
    },
    /// A deployment names an Enclave that the application does not contain.
    #[error("placement targets unknown Enclave `{enclave}`")]
    UnknownEnclavePlacement {
        /// Unknown Enclave identity.
        enclave: StableEnclaveId,
    },
    /// An Enclave has more than one explicit assignment.
    #[error("duplicate placement for Enclave `{enclave}`")]
    DuplicateEnclavePlacement {
        /// Enclave with multiple assignments.
        enclave: StableEnclaveId,
    },
    /// Two Enclaves assign a shared placement group to different Federates.
    #[error("placement group `{placement_group}` cannot belong to both `{first}` and `{second}`")]
    ConflictingPlacement {
        /// Group shared by the Enclaves.
        placement_group: PlacementGroupId,
        /// First selected owner.
        first: FederateId,
        /// Incompatible owner.
        second: FederateId,
    },
    /// More than one Federate was selected for a placement group.
    #[error("duplicate assignment for placement group `{placement_group}`")]
    DuplicatePlacementAssignment {
        /// Placement group with multiple assignments.
        placement_group: PlacementGroupId,
    },
    /// A deployment assigns a placement group absent from the topology.
    #[error("assignment targets unknown placement group `{placement_group}`")]
    UnknownPlacementGroup {
        /// Unknown placement-group identity.
        placement_group: PlacementGroupId,
    },
    /// A topology placement group has no owning Federate.
    #[error("placement group `{placement_group}` has no Federate assignment")]
    MissingPlacementAssignment {
        /// Placement group missing its assignment.
        placement_group: PlacementGroupId,
    },
    /// More than one configuration was supplied for a Federate.
    #[error("duplicate configuration for Federate `{federate}`")]
    DuplicateFederateConfig {
        /// Federate with multiple configurations.
        federate: FederateId,
    },
    /// More than one binding was supplied for a logical boundary.
    #[error("duplicate binding for boundary `{boundary}`")]
    DuplicateBoundaryBinding {
        /// Boundary with multiple selections.
        boundary: BoundaryId,
    },
    /// A cross-Federate topology boundary has no selected codec and transport.
    #[error("cross-Federate boundary `{boundary}` has no binding")]
    MissingBoundaryBinding {
        /// Cross-Federate topology boundary missing its selections.
        boundary: BoundaryId,
    },
    /// A binding targets a topology boundary that remains within one Federate.
    #[error("boundary binding for local boundary `{boundary}` is unexpected")]
    UnexpectedBoundaryBinding {
        /// Same-Federate topology boundary with superfluous selections.
        boundary: BoundaryId,
    },
    /// A binding targets no topology boundary.
    #[error("boundary binding targets unknown boundary `{boundary}`")]
    UnknownBoundaryBinding {
        /// Unknown topology boundary identity.
        boundary: BoundaryId,
    },
    /// A placement assignment references a Federate without a configuration.
    #[error(
        "placement group `{placement_group}` is assigned to Federate `{federate}` without a configuration"
    )]
    MissingFederateConfig {
        /// Placement group with the unresolved Federate assignment.
        placement_group: PlacementGroupId,
        /// Federate absent from the supplied configurations.
        federate: FederateId,
    },
    /// A supplied Federate configuration is not selected by any placement assignment.
    #[error("configuration for Federate `{federate}` is unused")]
    UnusedFederateConfig {
        /// Federate with no placement assignments.
        federate: FederateId,
    },
    /// A topology reactor does not belong to a source placement group.
    #[error("reactor `{reactor}` has no placement group")]
    UnplacedReactor {
        /// Reactor missing source placement.
        reactor: ReactorId,
    },
    /// Reactors in one Enclave resolve to different Federates.
    #[error("Enclave `{enclave}` is split between Federates `{first}` and `{second}`")]
    SplitEnclave {
        /// Enclave with conflicting Federate owners.
        enclave: StableEnclaveId,
        /// First resolved Federate owner in stable reactor order.
        first: FederateId,
        /// Conflicting Federate owner.
        second: FederateId,
    },
    /// No Federates are selected by the deployment placement assignments.
    #[error("deployment resolves to no Federates")]
    NoFederates,
    /// The coordination backend does not match the resolved Federate count.
    #[error("coordination `{coordination:?}` is invalid for {federate_count} resolved Federates")]
    InvalidCoordination {
        /// Number of canonical Federates selected by placement assignments.
        federate_count: usize,
        /// Coordination selection incompatible with that count.
        coordination: CoordinationSelection,
    },
}

/// Unique implementation selections in canonical component order.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ImplementationBindings(BTreeMap<ComponentInstanceId, ImplementationBinding>);

impl ImplementationBindings {
    /// Report the first duplicate in stable component order.
    fn canonical(
        bindings: impl IntoIterator<Item = ImplementationBinding>,
    ) -> Result<Self, ResolveError> {
        let mut canonical = ImplementationBindings::default();
        let mut duplicates = BTreeSet::new();
        for binding in bindings {
            if let Err(duplicate) = canonical.insert(binding) {
                duplicates.insert(duplicate.component().clone());
            }
        }
        if let Some(component) = duplicates.into_iter().next() {
            return Err(ResolveError::DuplicateComponentBinding { component });
        }
        Ok(canonical)
    }

    /// Insert one selection. Return the rejected binding if the component already has one.
    pub fn insert(&mut self, binding: ImplementationBinding) -> Result<(), ImplementationBinding> {
        match self.0.entry(binding.component().clone()) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(binding);
                Ok(())
            }
            std::collections::btree_map::Entry::Occupied(_) => Err(binding),
        }
    }

    /// Visit the selected implementations in stable component order.
    pub fn iter(&self) -> impl Iterator<Item = &ImplementationBinding> {
        self.0.values()
    }
}

/// Resolution only reads its inputs. Neither variant needs a clone operation.
#[derive(Debug, Eq)]
enum Input<'a, T> {
    /// Keep the value for the lifetime of this resolution.
    Owned(T),
    /// Read a value held by the caller.
    Borrowed(&'a T),
}

impl<T: PartialEq> PartialEq for Input<'_, T> {
    fn eq(&self, other: &Self) -> bool {
        **self == **other
    }
}

impl<T> Deref for Input<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        match self {
            Self::Owned(value) => value,
            Self::Borrowed(value) => value,
        }
    }
}

/// Local compilation preserves registration order in the caller's selection list.
#[derive(Debug, Eq)]
enum Selections<'a> {
    /// An existing canonical selection table.
    Canonical(Input<'a, ImplementationBindings>),
    /// Temporary index over the original bindings.
    Local(BTreeMap<&'a ComponentInstanceId, &'a ImplementationBinding>),
}

impl PartialEq for Selections<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.iter().eq(other.iter())
    }
}

impl Selections<'_> {
    /// Find the binding for one component.
    fn get(&self, component: &ComponentInstanceId) -> Option<&ImplementationBinding> {
        match self {
            Self::Canonical(table) => table.0.get(component),
            Self::Local(index) => index.get(component).copied(),
        }
    }

    /// Visit all bindings in stable component order.
    fn iter(&self) -> impl Iterator<Item = &ImplementationBinding> {
        let (canonical, local) = match self {
            Self::Canonical(table) => (Some(table), None),
            Self::Local(index) => (None, Some(index)),
        };
        canonical
            .into_iter()
            .flat_map(|t| t.iter())
            .chain(local.into_iter().flat_map(|i| i.values().copied()))
    }
}

/// A resolved deployment that owns all application inputs.
pub type ResolvedDeployment = DeploymentResolution<'static>;

/// Canonical deployment selections over owned or borrowed application inputs.
#[derive(Debug, Eq, PartialEq)]
pub struct DeploymentResolution<'app> {
    /// Target-neutral application structure.
    topology: Input<'app, ApplicationTopology>,
    /// Canonical descriptors, stored once per implementation identity.
    catalog: Input<'app, ImplementationCatalog>,
    /// Component implementation selections in stable component order.
    bindings: Selections<'app>,
    /// Placement ownership in stable group order.
    placements: BTreeMap<PlacementGroupId, PlacementAssignment>,
    /// Federate configurations in stable identity order.
    federates: BTreeMap<FederateId, FederateConfig>,
    /// Coordination backend selection for this deployment.
    coordination: CoordinationSelection,
    /// Boundary codec and transport selections in stable boundary order.
    boundary_bindings: BTreeMap<BoundaryId, BoundaryBinding>,
}

impl ResolvedDeployment {
    /// Resolve the local profile with no network or transport configuration.
    pub fn local(
        graph: &ApplicationTopology,
        catalog: ImplementationCatalog,
        bindings: impl IntoIterator<Item = ImplementationBinding>,
        target: super::TargetTriple,
    ) -> Result<Self, ResolveError> {
        Self::resolve_local(
            graph,
            Input::Owned(catalog),
            Selections::Canonical(Input::Owned(ImplementationBindings::canonical(bindings)?)),
            target,
        )
    }

    /// Validates and canonicalizes all deployment selections against one implementation catalog.
    pub fn new(
        topology: ApplicationTopology,
        catalog: ImplementationCatalog,
        bindings: impl IntoIterator<Item = ImplementationBinding>,
        placements: impl IntoIterator<Item = PlacementAssignment>,
        federates: impl IntoIterator<Item = FederateConfig>,
        coordination: CoordinationSelection,
        boundary_bindings: impl IntoIterator<Item = BoundaryBinding>,
    ) -> Result<Self, ResolveError> {
        let canonical = ImplementationBindings::canonical(bindings)?;
        Self::resolve(
            Input::Owned(topology),
            Input::Owned(catalog),
            Selections::Canonical(Input::Owned(canonical)),
            placements,
            federates,
            coordination,
            boundary_bindings,
        )
    }
}

impl<'app> DeploymentResolution<'app> {
    /// Resolve a local program without copying the catalog or the selected implementations.
    pub fn local_borrowed(
        graph: &ApplicationTopology,
        catalog: &'app ImplementationCatalog,
        bindings: &'app [ImplementationBinding],
        target: super::TargetTriple,
    ) -> Result<Self, ResolveError> {
        let mut index = BTreeMap::new();
        let mut duplicate = None;
        for binding in bindings {
            let id = binding.component();
            if index.insert(id, binding).is_some() {
                duplicate = Some(duplicate.map_or(id, |first| std::cmp::min(first, id)));
            }
        }
        if let Some(id) = duplicate {
            return Err(ResolveError::DuplicateComponentBinding {
                component: id.clone(),
            });
        }
        Self::resolve_local(
            graph,
            Input::Borrowed(catalog),
            Selections::Local(index),
            target,
        )
    }

    /// Use the same placement and host policy for either input lifetime.
    fn resolve_local(
        graph: &ApplicationTopology,
        catalog: Input<'app, ImplementationCatalog>,
        bindings: Selections<'app>,
        target: super::TargetTriple,
    ) -> Result<Self, ResolveError> {
        let (topology, plan) = super::DeploymentBuilder::local(graph)?.into_parts();
        let host = FederateConfig::new(
            FederateId::new("host")?,
            target,
            super::RuntimeBackendId::new("next")?,
            boomerang_runtime_types::image::RecoveryPolicy::FailStop,
        );
        Self::resolve(
            Input::Owned(topology),
            catalog,
            bindings,
            plan.placements,
            [host],
            CoordinationSelection::Local,
            [],
        )
    }

    /// Consumes this resolved deployment to produce validated, canonical, immutable compiled images.
    pub fn lower(self) -> Result<OwnedCompiledDeployment, CompileError> {
        super::lower::lower(&self)
    }

    /// Compiles policy-aware portable levels and their matching local companions together.
    ///
    /// `options` supplies stable reaction policies and bounded execution resources.
    /// This method resolves policies before graph analysis and canonical image construction.
    /// The first tuple element owns the canonical deployment image.
    /// The second owns one scheduling companion per Enclave, in the image's canonical Enclave order.
    /// No target initializer or authored callback executes during compilation.
    pub fn lower_portable(
        self,
        options: &PortableOptions,
    ) -> Result<(OwnedCompiledDeployment, Vec<OwnedLocalSchedule>), CompileError> {
        super::lower::lower_portable(None, None, &self, options)
    }

    /// Borrow application data while this deployment owns its placement and boundary policies.
    pub fn borrowed(
        topology: &'app ApplicationTopology,
        catalog: &'app ImplementationCatalog,
        bindings: &'app ImplementationBindings,
        placements: impl IntoIterator<Item = PlacementAssignment>,
        federates: impl IntoIterator<Item = FederateConfig>,
        coordination: CoordinationSelection,
        boundary_bindings: impl IntoIterator<Item = BoundaryBinding>,
    ) -> Result<Self, ResolveError> {
        Self::resolve(
            Input::Borrowed(topology),
            Input::Borrowed(catalog),
            Selections::Canonical(Input::Borrowed(bindings)),
            placements,
            federates,
            coordination,
            boundary_bindings,
        )
    }

    /// Validate both ownership modes with the same ordering and duplicate diagnostics.
    fn resolve(
        topology: Input<'app, ApplicationTopology>,
        catalog: Input<'app, ImplementationCatalog>,
        bindings: Selections<'app>,
        placements: impl IntoIterator<Item = PlacementAssignment>,
        federates: impl IntoIterator<Item = FederateConfig>,
        coordination: CoordinationSelection,
        boundary_bindings: impl IntoIterator<Item = BoundaryBinding>,
    ) -> Result<Self, ResolveError> {
        let mut canonical_placements = BTreeMap::new();
        let mut duplicate_placement_assignments = BTreeSet::new();
        for assignment in placements {
            let placement_group = assignment.placement_group().clone();
            if canonical_placements
                .insert(placement_group.clone(), assignment)
                .is_some()
            {
                duplicate_placement_assignments.insert(placement_group);
            }
        }
        if let Some(placement_group) = duplicate_placement_assignments.into_iter().next() {
            return Err(ResolveError::DuplicatePlacementAssignment { placement_group });
        }

        let mut canonical_federates = BTreeMap::new();
        let mut duplicate_federate_configs = BTreeSet::new();
        for federate in federates {
            let federate_id = federate.id().clone();
            if canonical_federates
                .insert(federate_id.clone(), federate)
                .is_some()
            {
                duplicate_federate_configs.insert(federate_id);
            }
        }
        if let Some(federate) = duplicate_federate_configs.into_iter().next() {
            return Err(ResolveError::DuplicateFederateConfig { federate });
        }

        let mut canonical_boundary_bindings = BTreeMap::new();
        let mut duplicate_boundary_bindings = BTreeSet::new();
        for binding in boundary_bindings {
            let boundary = binding.boundary().clone();
            if canonical_boundary_bindings
                .insert(boundary.clone(), binding)
                .is_some()
            {
                duplicate_boundary_bindings.insert(boundary);
            }
        }
        if let Some(boundary) = duplicate_boundary_bindings.into_iter().next() {
            return Err(ResolveError::DuplicateBoundaryBinding { boundary });
        }

        for binding in bindings.iter() {
            if topology.component(binding.component()).is_none() {
                return Err(ResolveError::UnknownComponentBinding {
                    component: binding.component().clone(),
                    implementation: binding.implementation().clone(),
                });
            }
        }
        for (component_id, component) in topology.components() {
            let binding = bindings.get(component_id).ok_or_else(|| {
                ResolveError::MissingComponentBinding {
                    component: component_id.clone(),
                }
            })?;
            let descriptor = catalog.get(binding.implementation()).ok_or_else(|| {
                ResolveError::MissingImplementation {
                    component: component_id.clone(),
                    implementation: binding.implementation().clone(),
                }
            })?;
            let provided = descriptor.contract_id();
            let provided_version = descriptor.contract_version();
            if component.contract() != provided || component.contract_version() != provided_version
            {
                return Err(ResolveError::ContractMismatch {
                    component: component_id.clone(),
                    required: component.contract().clone(),
                    required_version: component.contract_version(),
                    provided: provided.clone(),
                    provided_version,
                    implementation: binding.implementation().clone(),
                });
            }
        }

        for placement_group in canonical_placements.keys() {
            if topology.placement_group(placement_group).is_none() {
                return Err(ResolveError::UnknownPlacementGroup {
                    placement_group: placement_group.clone(),
                });
            }
        }
        for (placement_group, _) in topology.placement_groups() {
            if !canonical_placements.contains_key(placement_group) {
                return Err(ResolveError::MissingPlacementAssignment {
                    placement_group: placement_group.clone(),
                });
            }
        }

        for assignment in canonical_placements.values() {
            if !canonical_federates.contains_key(assignment.federate()) {
                return Err(ResolveError::MissingFederateConfig {
                    placement_group: assignment.placement_group().clone(),
                    federate: assignment.federate().clone(),
                });
            }
        }
        for federate in canonical_federates.keys() {
            if !canonical_placements
                .values()
                .any(|assignment| assignment.federate() == federate)
            {
                return Err(ResolveError::UnusedFederateConfig {
                    federate: federate.clone(),
                });
            }
        }

        coordination.validate_federate_count(canonical_federates.len())?;
        let cross_federate_boundaries =
            placement::cross_federate_boundaries(&topology, &canonical_placements)?;
        for boundary in canonical_boundary_bindings.keys() {
            if topology.connection(boundary).is_none() {
                return Err(ResolveError::UnknownBoundaryBinding {
                    boundary: boundary.clone(),
                });
            }
            if !cross_federate_boundaries.contains(boundary) {
                return Err(ResolveError::UnexpectedBoundaryBinding {
                    boundary: boundary.clone(),
                });
            }
        }
        for boundary in cross_federate_boundaries {
            if !canonical_boundary_bindings.contains_key(&boundary) {
                return Err(ResolveError::MissingBoundaryBinding { boundary });
            }
        }

        Ok(Self {
            topology,
            catalog,
            bindings,
            placements: canonical_placements,
            federates: canonical_federates,
            coordination,
            boundary_bindings: canonical_boundary_bindings,
        })
    }

    /// Returns the resolved application topology.
    pub fn topology(&self) -> &ApplicationTopology {
        &self.topology
    }

    /// Returns the canonical descriptor for one registered implementation.
    pub fn implementation(
        &self,
        implementation: &ImplementationId,
    ) -> Option<&crate::ComponentDescriptor> {
        self.catalog.get(implementation)
    }

    /// Iterates implementation bindings in stable component order.
    pub fn bindings(&self) -> impl Iterator<Item = &ImplementationBinding> {
        self.bindings.iter()
    }

    /// Looks up the selected implementation for a component.
    pub fn binding(&self, component: &ComponentInstanceId) -> Option<&ImplementationBinding> {
        self.bindings.get(component)
    }

    /// Iterates placement assignments in stable group order.
    pub fn placements(&self) -> impl Iterator<Item = &PlacementAssignment> {
        self.placements.values()
    }

    /// Looks up the Federate assignment for a placement group.
    pub fn placement(&self, placement_group: &PlacementGroupId) -> Option<&PlacementAssignment> {
        self.placements.get(placement_group)
    }

    /// Iterates Federate configurations in stable identity order.
    pub fn federates(&self) -> impl Iterator<Item = &FederateConfig> {
        self.federates.values()
    }

    /// Looks up the configuration selected for a Federate.
    pub fn federate(&self, federate: &FederateId) -> Option<&FederateConfig> {
        self.federates.get(federate)
    }

    /// Returns the selected coordination backend.
    pub fn coordination(&self) -> &CoordinationSelection {
        &self.coordination
    }

    /// Iterates boundary bindings in stable boundary order.
    pub fn boundary_bindings(&self) -> impl Iterator<Item = &BoundaryBinding> {
        self.boundary_bindings.values()
    }

    /// Looks up the selections bound to a logical boundary.
    pub fn boundary_binding(&self, boundary: &BoundaryId) -> Option<&BoundaryBinding> {
        self.boundary_bindings.get(boundary)
    }
}
