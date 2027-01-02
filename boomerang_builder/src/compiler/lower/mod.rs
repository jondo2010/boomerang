//! One-way materialization of resolved compiler semantics into owned runtime images.
//!
//! Lowering consumes [`super::ResolvedDeployment`], performs canonical stable-identity analysis and
//! selection, and produces [`OwnedCompiledDeployment`]. Builders issue each table's typed dense
//! keys while its shape is constructed; temporary stable-identity-to-key registries retain only
//! those owner-issued keys. Complete host tables seal before publication, and runtime image
//! consumers receive storage-erased `TinyMapRef` views.
//!
//! ```text
//! ResolvedDeployment
//!     -> canonical stable-ID selection and analysis
//!     -> owner-generated dense entity tables + packed anonymous relationships
//!     -> OwnedCompiledDeployment
//! ```
//!
//! Numeric casts, parallel ordinal counters, shared ordinals between key types, and
//! stringify/reparse bridges must not allocate or translate collection-owned keys. Code
//! generation renders the assignments made here; it does not perform a second lowering pass.

use super::{
    compiled::{BoundaryEndpointContract, OwnedBindingImage, OwnedRouteImage},
    coordination::project_central_rti,
    federation::{
        analyze_federation_graph, AnalyzedFederationGraph, FederationAnalysisError,
        FederationDelay, FederationEdge,
    },
    identity::canonical_identity_text,
    local::{
        policy, OwnedLocalSchedule, PortableDeadline, PortableOptions, PortableReactionPolicy,
    },
    packed::{PackedSliceBuilder, PackedSliceOverflow},
    ApplicationTopology, BoundaryId, ComponentInstanceId, CoordinationProjectionError,
    DeploymentResolution, GlobalFederationImage, ImplementationId, LocalObservations,
    OwnedCompiledDeployment, OwnedCoordinationProjection, OwnedEnclaveImage, OwnedFederateImage,
    PortId, Reaction, ReactionId, ReactorId, RequiredBinding, RequiredBindings,
    ResolvedInitializerAction, ResolvedInitializerCapabilities, StableEnclaveId, StablePath,
};
use crate::descriptor::{ActionSlotId, DescriptorBound, PortSlotId, ReactionSlotId, ReactorSlotId};
use boomerang_runtime_types::image::{
    ActionImage, ActionIndex, ActionSlotIndex, ActionTiming, BindingSlotIndex,
    BoundaryFailurePolicy, EnclaveIndex, FederateIndex, LevelReactionImage, LifecycleReactionImage,
    ModeImage, ModeIndex, PortImage, PortIndex, ReactionImage, ReactionIndex, ReactorImage,
    ReactorIndex, RecoveryPolicy, RouteDirection, ScopeImage, ScopeIndex, SecurityPolicy,
    StateSlotIndex, StorageBounds, TimerStartupImage, TimingDomain, TimingPolicy,
};
use std::collections::{BTreeMap, BTreeSet};
use tinymap::TinyMap;

mod enclave;
mod schedule;
pub use schedule::{PrecedenceCause, ReactionPrecedence};
#[cfg(test)]
mod tests;

/// A canonical compiled-image lowering failure.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum CompileError {
    /// This slice cannot project a distributed coordination backend.
    #[error("distributed coordination projection is not implemented")]
    UnsupportedCoordination,
    /// A physical connection crosses Federates before physical-time coordination is defined.
    #[error("cross-Federate physical connection '{boundary}' is unsupported")]
    UnsupportedPhysicalFederation {
        /// Stable boundary reserved for a later physical-time slice.
        boundary: BoundaryId,
    },
    /// Backend-neutral federation analysis rejected the resolved deployment graph.
    #[error(transparent)]
    FederationAnalysis(#[from] FederationAnalysisError),
    /// The analyzed federation cannot be represented by the selected coordination image.
    #[error(transparent)]
    CoordinationProjection(#[from] CoordinationProjectionError),
    /// A known roadmap policy is not supported by this compiler slice.
    #[error("unsupported {category} policy '{selection}'")]
    UnsupportedPolicy {
        /// Policy category being selected.
        category: &'static str,
        /// Canonical spelling of the known but unavailable policy.
        selection: &'static str,
    },
    /// A reaction requests a mode transition that the compiled image cannot yet represent.
    #[error("reaction {reaction} requests an unsupported compiled mode transition")]
    UnsupportedModeTransition {
        /// Stable identity of the transition-bearing reaction.
        reaction: ReactionId,
    },
    /// A component did not declare a required finite resource bound.
    #[error("component {component} in Enclave {enclave} has no {resource} bound")]
    UnboundedResource {
        /// Stable component identity.
        component: ComponentInstanceId,
        /// Stable Enclave identity.
        enclave: StableEnclaveId,
        /// Missing resource category.
        resource: &'static str,
    },
    /// A bounded resource cannot be represented or aggregated.
    #[error("{resource} bound overflows in Enclave {enclave}")]
    ResourceOverflow {
        /// Stable Enclave identity.
        enclave: StableEnclaveId,
        /// Overflowing resource category.
        resource: &'static str,
    },
    /// Root deployment validation failed before an Enclave could be selected.
    #[error("compiled deployment is invalid: {message}")]
    InvalidDeployment {
        /// Root image validation detail.
        message: String,
    },
    /// Lowering produced an invalid target-facing image.
    #[error("compiled Enclave {enclave} is invalid: {message}")]
    InvalidImage {
        /// Stable Enclave identity.
        enclave: StableEnclaveId,
        /// Runtime image validation detail.
        message: String,
    },
    /// Same-tag reaction dependencies contain a cycle.
    #[error("reaction dependency cycle in Enclave {enclave}: {dependencies:?}")]
    ReactionCycle {
        /// Stable Enclave identity.
        enclave: StableEnclaveId,
        /// Canonically ordered stable identities blocked by the cycle.
        reactions: Box<[ReactionId]>,
        /// Required edges inside cyclic components, including their static causes.
        dependencies: Box<[ReactionPrecedence]>,
    },
    /// An implementation descriptor does not provide one root reactor slot.
    #[error(
        "implementation {implementation} for component {component} declares {roots} root reactor slots"
    )]
    DescriptorRoot {
        /// Logical component instance receiving the implementation.
        component: ComponentInstanceId,
        /// Selected implementation with the invalid descriptor root shape.
        implementation: ImplementationId,
        /// Number of parentless descriptor reactor slots.
        roots: usize,
    },
    /// A logical runtime binding has no matching descriptor-local slot.
    #[error(
        "implementation {implementation} for component {component} has no {kind} slot matching {logical}"
    )]
    MissingDescriptorSlot {
        /// Logical component instance receiving the implementation.
        component: ComponentInstanceId,
        /// Selected implementation lacking the descriptor slot.
        implementation: ImplementationId,
        /// Required direct binding category.
        kind: &'static str,
        /// Fully qualified logical path of the unmatched binding.
        logical: String,
    },
    /// An initializer requires an action absent from its instance's Enclave.
    #[error("initializer {reactor} for component {component} requires missing action {action}")]
    MissingInitializerAction {
        /// Component instance receiving the initializer.
        component: ComponentInstanceId,
        /// Selected implementation declaring the initializer.
        implementation: ImplementationId,
        /// Descriptor-local reactor that declares the capability.
        reactor: ReactorSlotId,
        /// Descriptor-local action absent from the instance's action table.
        action: ActionSlotId,
    },
    /// A logical runtime binding matches more than one descriptor-local slot.
    #[error(
        "implementation {implementation} for component {component} has {candidates} {kind} slots matching {logical}"
    )]
    AmbiguousDescriptorSlot {
        /// Logical component instance receiving the implementation.
        component: ComponentInstanceId,
        /// Selected implementation with ambiguous descriptor slots.
        implementation: ImplementationId,
        /// Required direct binding category.
        kind: &'static str,
        /// Fully qualified logical path of the ambiguous binding.
        logical: String,
        /// Number of matching descriptor slots.
        candidates: usize,
    },
}

/// Canonical deployment-wide facts computed before image slicing.
struct GlobalAnalysis {
    /// Canonical backend-neutral federation facts projected by coordination adapters.
    federation: AnalyzedFederationGraph,
    /// Smallest stable port identity representing each zero-delay local equivalence class.
    port_representatives: BTreeMap<PortId, PortId>,
    /// Longest-predecessor dependency level for every reaction.
    reaction_levels: BTreeMap<ReactionId, u32>,
}

/// Resolves descriptor-local slots for one selected implementation.
struct DescriptorSlots<'a> {
    /// Logical component instance receiving the selected implementation.
    component: &'a ComponentInstanceId,
    /// Selected implementation exporting direct binding symbols.
    implementation: &'a ImplementationId,
    /// Canonical implementation descriptor.
    descriptor: &'a crate::descriptor::ComponentDescriptor,
    /// Unique parentless descriptor reactor slot.
    root: &'a crate::descriptor::ReactorSlot,
}

impl<'a> DescriptorSlots<'a> {
    /// Looks up the selected descriptor and its unique root reactor slot.
    fn for_component(
        deployment: &'a DeploymentResolution<'_>,
        component: &'a ComponentInstanceId,
    ) -> Result<Self, CompileError> {
        let binding = deployment
            .binding(component)
            .expect("resolved deployment binds every topology component");
        let descriptor = deployment
            .implementation(binding.implementation())
            .expect("resolved implementation exists");
        let instance = deployment
            .topology()
            .component(component)
            .expect("resolved component");
        let matches = match &binding.configured {
            Some((export, bounds)) => {
                instance
                    .declaration
                    .as_ref()
                    .is_some_and(|frozen| frozen.same_projection(export))
                    && *bounds == descriptor.bounds()
                    && descriptor
                        .declaration
                        .as_ref()
                        .is_some_and(|canonical| canonical.compatible(export))
            }
            None => match (&instance.declaration, &descriptor.declaration) {
                (None, None) => true,
                (Some(frozen), Some(export)) => frozen.same_projection(export),
                _ => false,
            },
        };
        if !matches {
            return Err(CompileError::InvalidDeployment {
                message: format!(
                    "reactor declaration for `{component}` differs from the selected export `{}`",
                    binding.implementation()
                ),
            });
        }
        let mut roots = descriptor
            .reactor_slots()
            .iter()
            .filter(|slot| slot.parent.is_none());
        let root = match (roots.next(), roots.count()) {
            (Some(root), 0) => root,
            (first, remaining) => {
                return Err(CompileError::DescriptorRoot {
                    component: component.clone(),
                    implementation: binding.implementation().clone(),
                    roots: usize::from(first.is_some()) + remaining,
                });
            }
        };
        Ok(Self {
            component,
            implementation: binding.implementation(),
            descriptor,
            root,
        })
    }

    /// Returns whether a logical identity and descriptor slot have equal relative paths.
    fn matches_relative_path(&self, logical: &StablePath, descriptor_slot: &StablePath) -> bool {
        let Some(logical) = logical
            .segments()
            .strip_prefix(self.component.path().segments())
        else {
            return false;
        };
        let Some(descriptor_slot) = descriptor_slot
            .segments()
            .strip_prefix(self.root.id.path().segments())
        else {
            return false;
        };
        logical == descriptor_slot
    }

    /// Resolves the descriptor reactor slot for one logical reactor.
    fn reactor_slot(
        &self,
        logical: &ReactorId,
    ) -> Result<&'a crate::descriptor::ReactorSlot, CompileError> {
        let matches = self
            .descriptor
            .reactor_slots()
            .iter()
            .filter(|slot| self.matches_relative_path(logical.path(), slot.id.path()));
        self.one_slot("reactor", logical.path(), matches)
    }

    /// Resolves the descriptor reaction slot for one logical reaction.
    fn reaction_slot(&self, logical: &ReactionId) -> Result<ReactionSlotId, CompileError> {
        let matches = self
            .descriptor
            .reaction_slots()
            .iter()
            .filter(|slot| self.matches_relative_path(logical.path(), slot.id.path()))
            .map(|slot| &slot.id);
        self.one_slot("reaction", logical.path(), matches).cloned()
    }

    /// Resolves the descriptor port slot for one logical port.
    fn port_slot(
        &self,
        logical: &PortId,
        bank: Option<super::BankMember>,
    ) -> Result<PortSlotId, CompileError> {
        let declaration = match bank {
            Some(_) if self.descriptor.declaration.is_some() => logical.path().clone(),
            Some(_) => logical
                .path()
                .parent()
                .expect("validated bank member has a base"),
            None => logical.path().clone(),
        };
        self.one_slot(
            "port",
            logical.path(),
            self.descriptor
                .port_slots()
                .iter()
                .filter(|slot| self.matches_relative_path(&declaration, slot.id.path()))
                .map(|slot| &slot.id),
        )
        .cloned()
    }

    /// Resolves the descriptor action slot for one logical action.
    fn action_slot(&self, logical: &super::ActionId) -> Result<ActionSlotId, CompileError> {
        self.one_slot(
            "action",
            logical.path(),
            self.descriptor
                .action_slots()
                .iter()
                .filter(|slot| self.matches_relative_path(logical.path(), slot.id.path()))
                .map(|slot| &slot.id),
        )
        .cloned()
    }

    /// Selects one matching descriptor slot and reports the exact candidate count.
    fn one_slot<T>(
        &self,
        kind: &'static str,
        logical: &StablePath,
        mut matches: impl Iterator<Item = T>,
    ) -> Result<T, CompileError> {
        let first = matches
            .next()
            .ok_or_else(|| CompileError::MissingDescriptorSlot {
                component: self.component.clone(),
                implementation: self.implementation.clone(),
                kind,
                logical: logical.to_string(),
            })?;
        let remaining = matches.count();
        if remaining == 0 {
            Ok(first)
        } else {
            Err(CompileError::AmbiguousDescriptorSlot {
                component: self.component.clone(),
                implementation: self.implementation.clone(),
                kind,
                logical: logical.to_string(),
                candidates: remaining + 1,
            })
        }
    }
}

/// Lower a deployment with the default reaction policy.
pub(super) fn lower(
    deployment: &DeploymentResolution<'_>,
) -> Result<OwnedCompiledDeployment, CompileError> {
    validate_policies(deployment)?;
    let slots = descriptor_slots(deployment)?;
    let analysis = analyze(deployment, None, &[])?;
    lower_image(None, deployment, &analysis, &slots)
}

/// Resolve portable policies before selecting levels and local schedules.
pub(super) fn lower_portable(
    ports: Option<&mut LocalObservations>,
    mut providers: Option<&mut super::deferred::RecordedProviders>,
    deployment: &DeploymentResolution<'_>,
    options: &PortableOptions,
) -> Result<(OwnedCompiledDeployment, Vec<OwnedLocalSchedule>), CompileError> {
    validate_policies(deployment)?;
    let slots = descriptor_slots(deployment)?;
    let selected = deployment
        .topology()
        .reactions()
        .map(|(id, reaction)| {
            let component = deployment
                .topology()
                .reactor(reaction.reactor())
                .expect("validated reaction owner")
                .component();
            Ok((
                (component.clone(), slots[component].reaction_slot(id)?),
                id.clone(),
            ))
        })
        .collect::<Result<policy::SelectedReactions, CompileError>>()?;
    let mut effective = options.clone();
    for (identity, id) in &selected {
        let Some(declaration) = &slots[&identity.0].descriptor.declaration else {
            continue;
        };
        let reaction = deployment
            .topology()
            .reaction(id)
            .expect("resolved reaction");
        let method = &declaration.reactions[reaction.declaration_position() as usize];
        let policy = effective
            .reactions
            .entry(identity.clone())
            .or_insert_with(|| PortableReactionPolicy {
                priority: method.priority,
                deadline: None,
            });
        if let Some((relative_nanos, response)) = &method.deadline {
            if policy.deadline.is_some() {
                return Err(CompileError::InvalidDeployment {
                    message: "conflicting declared and deployment deadlines".into(),
                });
            }
            policy.deadline = Some(PortableDeadline {
                relative_nanos: *relative_nanos,
                on_miss: Some(response.map_handler(|name| {
                    let slot = slots[&identity.0]
                        .root
                        .id
                        .path()
                        .append_name(name.as_str())
                        .expect("validated handler");
                    ReactionSlotId::from_path(slot)
                })),
            });
        }
    }
    let policies =
        policy::resolve(deployment.topology(), &selected, &effective).map_err(|message| {
            CompileError::InvalidDeployment {
                message: message.into(),
            }
        })?;
    let sources = providers.as_ref().map_or(&[][..], |p| p.sources.as_slice());
    let analysis = analyze(deployment, Some(&policies), sources)?;
    let mut image = lower_image(ports, deployment, &analysis, &slots)?;
    image.prepare_portable();
    let companions = image
        .enclaves()
        .values()
        .map(|enclave| {
            let logical = enclave
                .reactions()
                .values()
                .map(|reaction| {
                    let Some(RequiredBinding::Reaction {
                        component,
                        reaction,
                        ..
                    }) = enclave.required_bindings().get(reaction.binding())
                    else {
                        unreachable!("lowered reaction has a reaction binding")
                    };
                    &selected[&(component.clone(), reaction.clone())]
                })
                .collect::<TinyMap<ReactionIndex, _>>();
            let keys = logical
                .iter()
                .map(|(key, id)| (*id, key))
                .collect::<BTreeMap<_, _>>();
            if let Some(providers) = providers.as_deref_mut() {
                providers.deliveries = providers
                    .sources
                    .iter()
                    .map(|source| (keys[&source.reaction], source.delivery.clone()))
                    .collect();
            }
            let dense = logical
                .values()
                .map(|id| policies[*id].image(&keys))
                .collect::<TinyMap<ReactionIndex, _>>();
            OwnedLocalSchedule::derive(enclave, options, dense.as_view()).map_err(|message| {
                CompileError::InvalidDeployment {
                    message: message.into(),
                }
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok((image, companions))
}

/// Resolves descriptor ownership once before either lowering policy selects analysis.
fn descriptor_slots<'a>(
    deployment: &'a DeploymentResolution<'_>,
) -> Result<BTreeMap<ComponentInstanceId, DescriptorSlots<'a>>, CompileError> {
    deployment
        .bindings()
        .map(|binding| {
            let component = binding.component();
            Ok((
                component.clone(),
                DescriptorSlots::for_component(deployment, component)?,
            ))
        })
        .collect()
}

/// Materializes owner-issued runtime keys from completed semantic analysis.
fn lower_image(
    mut ports: Option<&mut LocalObservations>,
    deployment: &DeploymentResolution<'_>,
    analysis: &GlobalAnalysis,
    descriptor_slots: &BTreeMap<ComponentInstanceId, DescriptorSlots<'_>>,
) -> Result<OwnedCompiledDeployment, CompileError> {
    let mut federates = deployment.federates().collect::<Vec<_>>();
    federates.sort_by_cached_key(|federate| canonical_identity_text(federate.id()));
    let members = analysis.federation.members().to_vec().into_boxed_slice();
    let federation_edges = analysis.federation.edges().to_vec().into_boxed_slice();
    let topology = deployment.topology();
    let boundary_contracts = analysis
        .federation
        .edges()
        .iter()
        .flat_map(|edge| {
            let connection = topology
                .connection(edge.id())
                .expect("analyzed boundary exists");
            [connection.source(), connection.target()].map(|endpoint| {
                let port = topology
                    .port(endpoint)
                    .expect("validated boundary port exists");
                let reactor = topology
                    .reactor(port.reactor())
                    .expect("validated boundary owner exists");
                BoundaryEndpointContract {
                    boundary: edge.id().clone(),
                    endpoint: endpoint.clone(),
                    component: topology
                        .component(reactor.component())
                        .expect("validated component exists")
                        .clone(),
                }
            })
        })
        .collect();
    let mut in_transit_capacities = BTreeMap::new();
    let mut owned_federates: tinymap::HeapTinyMapBuilder<FederateIndex, _> =
        tinymap::HeapTinyMapBuilder::heap();
    let mut owned_enclaves: tinymap::HeapTinyMapBuilder<EnclaveIndex, _> =
        tinymap::HeapTinyMapBuilder::heap();
    for federate in federates {
        let mut enclaves = deployment
            .topology()
            .enclaves()
            .filter(|(_, enclave)| {
                let root = deployment
                    .topology()
                    .membership(enclave.root())
                    .expect("validated Enclave root exists");
                let group = root
                    .placement_group()
                    .expect("resolved Enclave root is placed");
                deployment
                    .placement(group)
                    .expect("resolved placement group is assigned")
                    .federate()
                    == federate.id()
            })
            .collect::<Vec<_>>();
        sort_by_encoded_identity(&mut enclaves);
        let enclaves = enclaves
            .into_iter()
            .map(|(id, _)| {
                enclave::lower_enclave(
                    deployment,
                    id,
                    analysis,
                    descriptor_slots,
                    ports.as_deref_mut(),
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        if matches!(
            deployment.coordination(),
            super::CoordinationSelection::Distributed {
                backend: super::CoordinationBackend::CentralRti,
            }
        ) {
            let capacity = enclaves.iter().try_fold(0u32, |total, enclave| {
                total
                    .checked_add(enclave.storage_bounds().event_capacity())
                    .ok_or_else(|| {
                        super::coordination::CoordinationProjectionError::InTransitCapacityOverflow {
                            member: federate.id().clone(),
                        }
                    })
            })?;
            in_transit_capacities.insert(federate.id().clone(), capacity);
        }
        let enclave_span = owned_enclaves
            .try_extend_exact(enclaves.into_iter())
            .map_err(|error| CompileError::InvalidDeployment {
                message: format!("Enclave table {error}"),
            })?;
        owned_federates
            .try_insert(OwnedFederateImage {
                id: federate.id().clone(),
                target: federate.target().clone(),
                runtime: federate.runtime().clone(),
                enclaves: enclave_span,
            })
            .map_err(|error| CompileError::InvalidDeployment {
                message: format!("Federate table {error}"),
            })?;
    }
    OwnedCompiledDeployment::new(
        GlobalFederationImage {
            members,
            edges: federation_edges,
            boundary_contracts,
        },
        owned_federates.seal(),
        owned_enclaves.seal(),
        match deployment.coordination() {
            super::CoordinationSelection::Local => OwnedCoordinationProjection::Local,
            super::CoordinationSelection::Distributed {
                backend: super::CoordinationBackend::CentralRti,
            } => OwnedCoordinationProjection::CentralRti(Box::new(project_central_rti(
                &analysis.federation,
                deployment,
                &in_transit_capacities,
            )?)),
            super::CoordinationSelection::Distributed { .. } => {
                return Err(CompileError::UnsupportedCoordination);
            }
        },
    )
    .map_err(|error| CompileError::InvalidDeployment {
        message: error.to_string(),
    })
}

/// Fails closed on typed roadmap policies not supported by this compiler slice.
fn validate_policies(deployment: &DeploymentResolution<'_>) -> Result<(), CompileError> {
    macro_rules! require {
        ($category:literal, $selection:expr, $supported:path) => {{
            let selection = $selection;
            if selection != $supported {
                return Err(CompileError::UnsupportedPolicy {
                    category: $category,
                    selection: selection.as_str(),
                });
            }
        }};
    }
    for federate in deployment.federates() {
        require!("recovery", federate.recovery(), RecoveryPolicy::FailStop);
    }
    for boundary in deployment.boundary_bindings() {
        let policies = boundary.policies();
        require!(
            "boundary-failure",
            policies.failure(),
            BoundaryFailurePolicy::PropagateStop
        );
        require!("timing", policies.timing(), TimingPolicy::BestEffort);
        require!("security", policies.security(), SecurityPolicy::None);
    }
    Ok(())
}

/// Computes canonical port equivalence and reaction levels over the complete deployment.
fn analyze(
    deployment: &DeploymentResolution<'_>,
    policies: Option<&policy::Policies>,
    providers: &[super::deferred::RecordedProvider],
) -> Result<GlobalAnalysis, CompileError> {
    let topology = deployment.topology();
    let federation = analyze_federation_graph(
        deployment.federates().map(|federate| federate.id().clone()),
        topology
            .connections()
            .map(|(_, connection)| federation_edge(deployment, connection))
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .flatten(),
    )?;
    let port_representatives = canonical_port_representatives(topology);
    let mut levels = BTreeMap::new();
    for (enclave, _) in topology.enclaves() {
        let reactions = topology
            .reactions()
            .filter(|(_, reaction)| {
                topology
                    .membership(reaction.reactor())
                    .is_some_and(|reactor| reactor.enclave() == enclave)
            })
            .collect::<Vec<_>>();
        levels.extend(schedule::levels(
            topology,
            enclave,
            &reactions,
            &port_representatives,
            policies,
            providers,
        )?);
    }
    Ok(GlobalAnalysis {
        federation,
        port_representatives,
        reaction_levels: levels,
    })
}

/// Resolves one cross-Federate connection into a backend-neutral graph edge.
fn federation_edge(
    deployment: &DeploymentResolution<'_>,
    connection: &super::Connection,
) -> Result<Option<FederationEdge>, CompileError> {
    let topology = deployment.topology();
    let owner = |port: &PortId| {
        let reactor = topology
            .port(port)
            .and_then(|port| topology.membership(port.reactor()))?;
        let enclave = topology.enclave(reactor.enclave())?;
        let group = topology.membership(enclave.root())?.placement_group()?;
        Some(deployment.placement(group)?.federate())
    };
    let Some(source) = owner(connection.source()) else {
        return Ok(None);
    };
    let Some(target) = owner(connection.target()) else {
        return Ok(None);
    };
    if source == target {
        return Ok(None);
    }
    let after = match connection.semantics() {
        super::ConnectionSemantics::Logical { after } => after,
        super::ConnectionSemantics::Physical { .. } => {
            return Err(CompileError::UnsupportedPhysicalFederation {
                boundary: connection.id().clone(),
            });
        }
    };
    let Ok(delay) = u64::try_from(after.map_or(0, |delay| delay.whole_nanoseconds())) else {
        return Ok(None);
    };
    Ok(Some(FederationEdge::new(
        source.clone(),
        target.clone(),
        connection.id().clone(),
        FederationDelay::from_nanos(delay),
    )))
}

/// Selects the smallest stable identity for each direct local port equivalence class.
fn canonical_port_representatives(topology: &ApplicationTopology) -> BTreeMap<PortId, PortId> {
    let mut parents = topology
        .ports()
        .map(|(id, _)| (id.clone(), id.clone()))
        .collect::<BTreeMap<_, _>>();
    for (_, connection) in topology.connections() {
        let source_enclave = topology
            .port(connection.source())
            .and_then(|port| topology.membership(port.reactor()))
            .map(|reactor| reactor.enclave());
        let target_enclave = topology
            .port(connection.target())
            .and_then(|port| topology.membership(port.reactor()))
            .map(|reactor| reactor.enclave());
        let zero_delay = matches!(
            connection.semantics(),
            super::ConnectionSemantics::Logical { after }
                if !after.is_some_and(|delay| delay > time::Duration::ZERO)
        );
        if !zero_delay || source_enclave != target_enclave {
            continue;
        }
        let source = port_root(&parents, connection.source());
        let target = port_root(&parents, connection.target());
        let (representative, other) =
            if canonical_identity_text(&source) <= canonical_identity_text(&target) {
                (source, target)
            } else {
                (target, source)
            };
        parents.insert(other, representative);
    }
    let keys = parents.keys().cloned().collect::<Vec<_>>();
    for key in keys {
        let root = port_root(&parents, &key);
        parents.insert(key, root);
    }
    parents
}

/// Follows one union-find chain to its canonical stable representative.
fn port_root(parents: &BTreeMap<PortId, PortId>, port: &PortId) -> PortId {
    let mut root = port;
    while &parents[root] != root {
        root = &parents[root];
    }
    root.clone()
}

/// Converts an optional duration into a checked non-negative nanosecond value.
fn duration_nanos(
    duration: Option<time::Duration>,
    enclave: &StableEnclaveId,
) -> Result<u64, CompileError> {
    duration.map_or(Ok(0), |duration| {
        u64::try_from(duration.whole_nanoseconds()).map_err(|_| CompileError::ResourceOverflow {
            enclave: enclave.clone(),
            resource: "connection-delay",
        })
    })
}

/// Aggregates component-wide bounds for every component touching one Enclave.
fn storage_bounds(
    deployment: &DeploymentResolution<'_>,
    enclave: &StableEnclaveId,
    reactors: &[(&ReactorId, &super::Reactor)],
    action_count: usize,
) -> Result<StorageBounds, CompileError> {
    let components = reactors
        .iter()
        .map(|(_, reactor)| reactor.component().clone())
        .collect::<BTreeSet<_>>();
    let mut queue = 0u64;
    let mut payload = 0u64;
    let mut state = 0u64;
    let mut scratch = 0u64;
    for component in components {
        let binding = deployment
            .binding(&component)
            .expect("resolved component selection");
        let bounds = deployment
            .implementation(binding.implementation())
            .expect("resolved implementation descriptor")
            .bounds();
        queue = checked_bound(
            queue,
            bounds.queue_capacity,
            "event-queue",
            &component,
            enclave,
        )?;
        payload = checked_bound(
            payload,
            bounds.payload_bytes,
            "payload-bytes",
            &component,
            enclave,
        )?;
        state = checked_bound(
            state,
            bounds.state_bytes,
            "state-bytes",
            &component,
            enclave,
        )?;
        scratch = checked_bound(
            scratch,
            bounds.scratch_bytes,
            "scratch-bytes",
            &component,
            enclave,
        )?;
    }
    Ok(StorageBounds::new(
        u32::try_from(reactors.len()).map_err(|_| CompileError::ResourceOverflow {
            enclave: enclave.clone(),
            resource: "state-slots",
        })?,
        u32::try_from(action_count).map_err(|_| CompileError::ResourceOverflow {
            enclave: enclave.clone(),
            resource: "action-slots",
        })?,
        u32::try_from(queue).map_err(|_| CompileError::ResourceOverflow {
            enclave: enclave.clone(),
            resource: "event-queue",
        })?,
        payload,
        state,
        scratch,
    ))
}

/// Adds one declared bound or reports the missing/overflowing resource identity.
fn checked_bound(
    total: u64,
    bound: DescriptorBound,
    resource: &'static str,
    component: &ComponentInstanceId,
    enclave: &StableEnclaveId,
) -> Result<u64, CompileError> {
    let DescriptorBound::Known(value) = bound else {
        return Err(CompileError::UnboundedResource {
            component: component.clone(),
            enclave: enclave.clone(),
            resource,
        });
    };
    total
        .checked_add(value)
        .ok_or_else(|| CompileError::ResourceOverflow {
            enclave: enclave.clone(),
            resource,
        })
}

/// Orders stable-identity records by their canonical encoded text.
fn sort_by_encoded_identity<I: std::fmt::Display, T>(values: &mut [(&I, &T)]) {
    values.sort_by_cached_key(|(identity, _)| canonical_identity_text(*identity));
}

/// Returns the canonical secondary ordering for a route pair.
const fn route_direction_rank(direction: RouteDirection) -> u8 {
    match direction {
        RouteDirection::Inbound => 0,
        RouteDirection::Outbound => 1,
    }
}

/// Apply the same reactor and mode order used to lower one local enclave.
pub(super) fn local_mode_ids(topology: &ApplicationTopology) -> Vec<&super::ModeId> {
    let mut reactors = topology.reactors().collect::<Vec<_>>();
    sort_by_encoded_identity(&mut reactors);
    enclave::ordered_modes(topology, &reactors)
        .into_iter()
        .map(|(id, _)| id)
        .collect()
}
