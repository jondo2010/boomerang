//! Typed placement over a frozen graph. Tokens never enter persistent identities.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

/// Process-local issuer shared by a placement builder and its finished placement.
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
struct PlacementOwner(std::num::NonZeroU64);

/// A Federate selected in one deployment.
#[derive(Clone, Debug)]
pub struct FederateHandle {
    /// Token for the deployment builder that issued this handle.
    owner: PlacementOwner,
    /// Stable identity of the selected Federate.
    id: FederateId,
}
impl FederateHandle {
    /// Stable identity used in member artifacts.
    pub fn id(&self) -> &FederateId {
        &self.id
    }
}

/// An explicit Enclave belonging to one Federate.
#[derive(Clone, Debug)]
pub struct EnclaveHandle {
    /// Federate that hosts this enclave.
    member: FederateHandle,
    /// Stable identity of the enclave within the deployment.
    id: StableEnclaveId,
}
impl EnclaveHandle {
    /// Stable identity independent of the root reactor.
    pub fn id(&self) -> &StableEnclaveId {
        &self.id
    }
}

/// A direct member assignment or an explicit Enclave.
pub struct Destination(FederateHandle, Option<StableEnclaveId>);
impl From<&FederateHandle> for Destination {
    fn from(member: &FederateHandle) -> Self {
        Self(member.clone(), None)
    }
}
impl From<&EnclaveHandle> for Destination {
    fn from(enclave: &EnclaveHandle) -> Self {
        Self(enclave.member.clone(), Some(enclave.id.clone()))
    }
}

/// A validated placement and its target overrides. The original graph stays reusable.
#[derive(Debug)]
pub struct Placement {
    /// Token for Federate handles accepted by this plan.
    owner: PlacementOwner,
    /// Application graph with resolved component placements.
    topology: ApplicationTopology,
    /// Assignments and boundaries for this deployment.
    placement: PlacementPlan,
    /// Selected compilation targets by Federate.
    targets: BTreeMap<FederateId, TargetTriple>,
}
impl Placement {
    /// Inspect the resolved graph.
    pub fn topology(&self) -> &ApplicationTopology {
        &self.topology
    }
    /// Check graph identity before passing selections to the compiler.
    pub fn belongs_to(&self, graph: &ApplicationTopology) -> bool {
        self.topology.identity().belongs_to(graph)
    }
    /// Reject a member of any other deployment, including another placement of this graph.
    pub fn contains(&self, member: &FederateHandle) -> bool {
        self.owner == member.owner
    }
    /// Return the sole member of a local deployment, including the implicit host.
    pub fn local_member(&self) -> Option<FederateHandle> {
        let placements = self.assignments();
        let id = placements.first()?.federate();
        placements
            .iter()
            .all(|p| p.federate() == id)
            .then(|| FederateHandle {
                owner: self.owner,
                id: id.clone(),
            })
    }
    /// Borrow the canonical assignments and network boundaries.
    pub fn placement(&self) -> &PlacementPlan {
        &self.placement
    }
    /// Canonical cross-Federate connection identities.
    pub fn boundaries(&self) -> impl Iterator<Item = &BoundaryId> {
        self.placement.boundaries.iter()
    }
    /// Group ownership for lowering.
    pub fn assignments(&self) -> &[PlacementAssignment] {
        &self.placement.placements
    }
    /// Target override for a member, if supplied.
    pub fn target(&self, id: &FederateId) -> Option<&TargetTriple> {
        self.targets.get(id)
    }
    /// Consume a placement for owned compiler resolution.
    pub fn into_parts(self) -> (ApplicationTopology, PlacementPlan) {
        (self.topology, self.placement)
    }
}

/// Collect deployment choices without changing the graph.
pub struct PlacementBuilder<'a> {
    /// Frozen graph whose instances need destinations.
    graph: &'a ApplicationTopology,
    /// Shared token for handles from this builder.
    owner: PlacementOwner,
    /// Declared Federate identities for duplicate detection.
    members: BTreeSet<FederateId>,
    /// Enclave identities reserved by explicit declarations.
    explicit: BTreeSet<StableEnclaveId>,
    /// Explicit destinations by component instance.
    assignments: BTreeMap<ComponentInstanceId, EnclaveHandle>,
    /// Destination for components without an explicit assignment.
    default: Option<EnclaveHandle>,
    /// Requested compilation targets by Federate.
    targets: BTreeMap<FederateId, TargetTriple>,
}
impl<'a> PlacementBuilder<'a> {
    /// Start an independent placement.
    pub fn new(graph: &'a ApplicationTopology) -> Self {
        Self {
            graph,
            owner: PlacementOwner(new_owner()),
            members: BTreeSet::new(),
            explicit: BTreeSet::new(),
            assignments: BTreeMap::new(),
            default: None,
            targets: BTreeMap::new(),
        }
    }
    /// Place the complete graph in one local host Enclave.
    pub fn local(graph: &'a ApplicationTopology) -> Result<Placement, ResolveError> {
        let mut builder = Self::new(graph);
        let host = builder.federate("host")?;
        builder.default_destination(&host)?;
        builder.finish()
    }
    /// Declare one named member.
    pub fn federate(&mut self, name: &str) -> Result<FederateHandle, ResolveError> {
        let id = FederateId::new(name)?;
        if !self.members.insert(id.clone()) {
            return Err(ResolveError::InvalidSelection(format!(
                "duplicate Federate {name}"
            )));
        }
        Ok(FederateHandle {
            owner: self.owner,
            id,
        })
    }
    /// Reject Federate handles from another builder.
    fn check(&self, member: &FederateHandle) -> Result<(), ResolveError> {
        if self.owner == member.owner {
            Ok(())
        } else {
            Err(ResolveError::ForeignHandle)
        }
    }
    /// Declare an execution domain with a member-relative name.
    pub fn enclave(
        &mut self,
        member: &FederateHandle,
        name: &str,
    ) -> Result<EnclaveHandle, ResolveError> {
        self.check(member)?;
        let id = StableEnclaveId::from_path(
            StablePath::from_name("explicit")?
                .append_name(member.id.as_str())?
                .append_name(name)?,
        );
        self.insert_enclave(member, id)
    }

    /// Preserve a deployment-wide name in generated bindings and telemetry across placements.
    pub fn named_enclave(
        &mut self,
        member: &FederateHandle,
        name: &str,
    ) -> Result<EnclaveHandle, ResolveError> {
        self.check(member)?;
        self.insert_enclave(
            member,
            StableEnclaveId::from_path(StablePath::from_name(name)?),
        )
    }

    /// Reserve a unique enclave identity for a Federate.
    fn insert_enclave(
        &mut self,
        member: &FederateHandle,
        id: StableEnclaveId,
    ) -> Result<EnclaveHandle, ResolveError> {
        if !self.explicit.insert(id.clone()) {
            return Err(ResolveError::DuplicateEnclavePlacement { enclave: id });
        }
        Ok(EnclaveHandle {
            member: member.clone(),
            id,
        })
    }
    /// Resolve a destination to an explicit enclave or the implicit Federate enclave.
    fn destination(
        &self,
        Destination(member, explicit): Destination,
    ) -> Result<EnclaveHandle, ResolveError> {
        self.check(&member)?;
        let id = match explicit {
            Some(id) => id,
            None => StableEnclaveId::from_path(
                StablePath::from_name("implicit")?.append_name(member.id.as_str())?,
            ),
        };
        Ok(EnclaveHandle { member, id })
    }
    /// Supply an owner only for otherwise unassigned roots.
    pub fn default_destination(
        &mut self,
        destination: impl Into<Destination>,
    ) -> Result<(), ResolveError> {
        if self.default.is_some() {
            return Err(ResolveError::InvalidSelection(
                "duplicate default destination".into(),
            ));
        }
        self.default = Some(self.destination(destination.into())?);
        Ok(())
    }
    /// Assign one instance exactly once.
    pub fn assign<P>(
        &mut self,
        instance: &Instance<P>,
        destination: impl Into<Destination>,
    ) -> Result<(), ResolveError> {
        if !instance.belongs_to(self.graph) {
            return Err(ResolveError::ForeignHandle);
        }
        let destination = self.destination(destination.into())?;
        if self.assignments.contains_key(instance.id()) {
            return Err(ResolveError::InvalidSelection(format!(
                "duplicate assignment for {}",
                instance.id()
            )));
        }
        self.assignments.insert(instance.id().clone(), destination);
        Ok(())
    }
    /// Override the default Cargo target for one member.
    pub fn target(
        &mut self,
        member: &FederateHandle,
        triple: TargetTriple,
    ) -> Result<(), ResolveError> {
        self.check(member)?;
        if self.targets.contains_key(&member.id) {
            return Err(ResolveError::InvalidSelection(format!(
                "duplicate target for {}",
                member.id
            )));
        }
        self.targets.insert(member.id.clone(), triple);
        Ok(())
    }
    /// Resolve containment and classify network boundaries after membership is complete.
    pub fn finish(self) -> Result<Placement, ResolveError> {
        if self.graph.enclaves().next().is_some() {
            return Err(ResolveError::InvalidSelection(
                "graph already contains explicit placement".into(),
            ));
        }
        let mut instances = BTreeMap::new();
        let mut owners = BTreeMap::new();
        for (id, reactor) in self.graph.reactors() {
            let component = reactor.component();
            if instances.contains_key(component) {
                continue;
            }
            // Stable paths order every structural parent before its children.
            let inherited = reactor
                .parent()
                .and_then(|parent| self.graph.reactor(parent))
                .and_then(|p| instances.get(p.component()));
            let selected = self
                .assignments
                .get(component)
                .or(self.default.as_ref().filter(|_| inherited.is_none()));
            let enclave = if let Some(selected) = selected {
                if inherited.is_some_and(|parent| parent != &selected.id) {
                    return Err(ResolveError::InvalidSelection(format!(
                        "direct child {component} crosses an Enclave boundary"
                    )));
                }
                owners.insert(selected.id.clone(), selected.member.id.clone());
                selected.id.clone()
            } else {
                inherited
                    .cloned()
                    .ok_or_else(|| ResolveError::UnplacedReactor {
                        reactor: id.clone(),
                    })?
            };
            instances.insert(component.clone(), enclave);
        }
        if owners.is_empty() {
            return Err(ResolveError::NoFederates);
        }
        if let Some(unused) = self.explicit.iter().find(|id| !owners.contains_key(*id)) {
            return Err(ResolveError::InvalidSelection(format!(
                "empty Enclave {unused}"
            )));
        }
        if let Some(unused) = self
            .members
            .iter()
            .find(|id| !owners.values().any(|owner| owner == *id))
        {
            return Err(ResolveError::InvalidSelection(format!(
                "empty Federate {unused}"
            )));
        }
        let topology = self.graph.placed(&instances)?;
        let placement = topology.place_enclaves(None, owners)?;
        Ok(Placement {
            owner: self.owner,
            topology,
            placement,
            targets: self.targets,
        })
    }
}
