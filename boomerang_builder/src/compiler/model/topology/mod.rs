//! Validate staged declarations before exposing an immutable application topology.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    sync::Arc,
};

use super::{
    action::{Action, ActionKind},
    component::ComponentInstance,
    connection::{Connection, ConnectionSemantics},
    enclave::Enclave,
    mode::Mode,
    placement_group::PlacementGroup,
    port::{Port, PortDirection},
    reaction::{Reaction, ReactionOptions, ReactionRelation, ReactionRelationTarget},
    reactor::{Reactor, ReactorPlacement},
    BankMember,
};
use crate::compiler::{authoring::DeclarationId, TopologyAuthoringError, TopologyIdentity};
use crate::compiler::{
    debug, diagram, resolved, ActionId, ApplicationId, BoundaryId, ComponentInstanceId, FederateId,
    InvalidStableId, ModeId, PlacementGroupId, PlacementPlan, PortId, ReactionId, ReactorId,
    ResolveError, StableEnclaveId, StablePath, StablePathSegment,
};
use petgraph::prelude::DiGraphMap;

/// Reports an invalid declaration or cross-entity structural reference.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum TopologyBuildError {
    /// The process or draft exhausted its supply of unique handle identities.
    #[error("topology handle identity exhausted")]
    IdentityExhausted,
    /// A stable identity was declared more than once for an entity category.
    #[error("duplicate {kind} identity '{id}'")]
    DuplicateIdentity {
        /// Entity category.
        kind: &'static str,
        /// Conflicting canonical identity.
        id: String,
    },
    /// A stable reference did not resolve to the expected entity category.
    #[error("{owner} references missing {kind} '{id}'")]
    MissingReference {
        /// Entity containing the invalid reference.
        owner: String,
        /// Expected entity category.
        kind: &'static str,
        /// Missing canonical identity.
        id: String,
    },
    /// An entity is attached to an inconsistent owner or parent.
    #[error("invalid ownership for {entity}: {reason}")]
    InvalidOwnership {
        /// Entity with invalid ownership.
        entity: String,
        /// Validation reason.
        reason: String,
    },
    /// A connection violates structural direction rules.
    #[error("invalid connection '{connection}': {reason}")]
    InvalidConnection {
        /// Stable connection identity.
        connection: BoundaryId,
        /// Validation reason.
        reason: &'static str,
    },
    /// A reaction relation is duplicated or has inconsistent ordering.
    #[error("invalid relations for reaction '{reaction}': {reason}")]
    InvalidReactionRelations {
        /// Stable reaction identity.
        reaction: ReactionId,
        /// Validation reason.
        reason: &'static str,
    },
    /// A direct reaction relation crosses an Enclave boundary.
    #[error(
        "reaction '{reaction}' in Enclave '{reaction_enclave}' references {target:?} in Enclave '{target_enclave}'; cross-Enclave communication must use a Connection"
    )]
    CrossEnclaveReactionRelation {
        /// Stable reaction identity.
        reaction: ReactionId,
        /// Enclave containing the reaction.
        reaction_enclave: StableEnclaveId,
        /// Stable action or port target.
        target: ReactionRelationTarget,
        /// Enclave containing the target.
        target_enclave: StableEnclaveId,
    },
    /// A mode hierarchy or modal reaction reference is invalid.
    #[error("invalid modal structure for '{entity}': {reason}")]
    InvalidModalStructure {
        /// Stable entity identity.
        entity: String,
        /// Validation reason.
        reason: String,
    },
}

/// Stages structural declarations by stable identity before validation.
#[derive(Debug)]
pub struct ApplicationTopologyBuilder {
    /// Stable identity of the application being assembled.
    application_id: ApplicationId,
    /// A callback can swap raw builders. Keep its records unauthorized until it returns.
    pending: Option<DeclarationId>,
    /// Components ordered by stable identity.
    components: BTreeMap<ComponentInstanceId, ComponentInstance>,
    /// Reactors ordered by stable identity.
    reactors: BTreeMap<ReactorId, Reactor>,
    /// Actions ordered by stable identity.
    actions: BTreeMap<ActionId, Action>,
    /// Keep the issuing declaration with each typed port until the graph freezes.
    ports: BTreeMap<PortId, DraftPort>,
    /// Reactions ordered by stable identity.
    reactions: BTreeMap<ReactionId, Reaction>,
    /// Connections ordered by stable identity.
    connections: BTreeMap<BoundaryId, Connection>,
    /// Modes ordered by stable identity.
    modes: BTreeMap<ModeId, Mode>,
    /// Deployment membership, empty for an unplaced graph.
    membership: BTreeMap<ReactorId, ReactorPlacement>,
    /// Enclaves ordered by stable identity.
    enclaves: BTreeMap<StableEnclaveId, Enclave>,
    /// Placement groups ordered by stable identity.
    placement_groups: BTreeMap<PlacementGroupId, PlacementGroup>,
}

/// Raw compiler records have no typed handle. Only typed declarations can authorize connections.
#[derive(Debug)]
struct DraftPort {
    /// Structural information retained by the frozen graph.
    port: Port,
    /// Origin of the handle issued during authoring.
    declaration: Option<DeclarationId>,
}

/// Insert a declaration or report its duplicate stable identity.
macro_rules! insert_unique {
    ($map:expr, $id:expr, $value:expr, $kind:literal) => {{
        let id = $id;
        match $map.entry(id) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert($value);
                Ok(())
            }
            std::collections::btree_map::Entry::Occupied(entry) => {
                Err(TopologyBuildError::DuplicateIdentity {
                    kind: $kind,
                    id: entry.key().to_string(),
                })
            }
        }
    }};
}

impl ApplicationTopologyBuilder {
    /// Creates an empty topology builder.
    pub(crate) fn new(application_id: impl Into<Box<str>>) -> Result<Self, InvalidStableId> {
        Ok(Self::empty(ApplicationId::new(application_id)?))
    }

    /// Start a set of additions without copying any existing records.
    pub(in crate::compiler) fn additions(&self) -> Self {
        Self::empty(self.application_id.clone())
    }

    /// Allocate tables only when the first record of each kind arrives.
    fn empty(application_id: ApplicationId) -> Self {
        Self {
            application_id,
            pending: None,
            components: BTreeMap::new(),
            reactors: BTreeMap::new(),
            actions: BTreeMap::new(),
            ports: BTreeMap::new(),
            reactions: BTreeMap::new(),
            connections: BTreeMap::new(),
            modes: BTreeMap::new(),
            membership: BTreeMap::new(),
            enclaves: BTreeMap::new(),
            placement_groups: BTreeMap::new(),
        }
    }

    /// Reject conflicts before projection. Move only new records after projection succeeds.
    pub(in crate::compiler) fn commit<T, E: From<TopologyBuildError>>(
        &mut self,
        additions: Self,
        project: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, E> {
        // Check every table before changing any of them. Extending by insertion avoids
        // a scan over the entire existing graph for each small transaction.
        macro_rules! merge {
            ($($table:ident => $kind:literal),+ $(,)?) => {{
                $(
                    if let Some(id) = additions.$table.keys().find(|id| self.$table.contains_key(*id)) {
                        return Err(TopologyBuildError::DuplicateIdentity {
                            kind: $kind,
                            id: id.to_string(),
                        }.into());
                    }
                )+
                let result = project()?;
                $(self.$table.extend(additions.$table);)+
                Ok(result)
            }};
        }
        merge! {
            components => "component",
            reactors => "reactor",
            actions => "action",
            ports => "port",
            reactions => "reaction",
            connections => "connection",
            modes => "mode",
            membership => "reactor placement",
            enclaves => "enclave",
            placement_groups => "placement group",
        }
    }

    /// Reject duplicate component paths before user code can issue handles.
    pub(in crate::compiler) fn contains_component(&self, id: &ComponentInstanceId) -> bool {
        self.components.contains_key(id)
    }

    /// Stages one component declaration.
    pub fn add_component(
        &mut self,
        component: ComponentInstance,
    ) -> Result<(), TopologyBuildError> {
        let id = component.id.clone();
        insert_unique!(self.components, id, component, "component")
    }

    /// Look up the frozen reactor declaration for a component.
    pub(in crate::compiler) fn declaration(
        &self,
        id: &ComponentInstanceId,
    ) -> Option<&crate::compiler::ReactorDeclaration> {
        self.components.get(id)?.declaration.as_deref()
    }
    /// Freeze the configuration of a component declared by the typed builder.
    pub(in crate::compiler) fn set_reactor_declaration(
        &mut self,
        component: &ComponentInstanceId,
        declaration: std::sync::Arc<crate::compiler::ReactorDeclaration>,
    ) {
        self.components
            .get_mut(component)
            .expect("staged component")
            .declaration = Some(declaration);
    }

    /// Stages one reactor declaration.
    pub fn add_reactor(
        &mut self,
        (reactor, placement): (Reactor, ReactorPlacement),
    ) -> Result<(), TopologyBuildError> {
        let id = reactor.id.clone();
        self.add_logical_reactor(reactor)?;
        self.membership.insert(id, placement);
        Ok(())
    }

    /// Add a reactor whose component will receive placement at deployment resolution.
    pub fn add_logical_reactor(&mut self, reactor: Reactor) -> Result<(), TopologyBuildError> {
        let id = reactor.id.clone();
        insert_unique!(self.reactors, id, reactor, "reactor")
    }

    /// Stages one action declaration.
    pub fn add_action(
        &mut self,
        id: ActionId,
        reactor: ReactorId,
        kind: ActionKind,
        declaration_position: u32,
        mode: Option<ModeId>,
    ) -> Result<(), TopologyBuildError> {
        let action = Action {
            id: id.clone(),
            reactor,
            kind,
            declaration_position,
            mode,
        };
        insert_unique!(self.actions, id, action, "action")
    }

    /// Stages one port declaration.
    pub fn add_port(
        &mut self,
        id: PortId,
        reactor: ReactorId,
        direction: PortDirection,
        bank: Option<BankMember>,
        declaration_position: u32,
        mode: Option<ModeId>,
    ) -> Result<(), TopologyBuildError> {
        let port = Port {
            id: id.clone(),
            reactor,
            direction,
            bank,
            declaration_position,
            mode,
        };
        insert_unique!(
            self.ports,
            id,
            DraftPort {
                port,
                declaration: None
            },
            "port"
        )
    }

    /// Bind this set of records to the callback that must return it.
    pub(in crate::compiler) fn declare<T>(
        &mut self,
        id: DeclarationId,
        callback: impl FnOnce(&mut Self) -> Result<T, TopologyAuthoringError>,
    ) -> Result<T, TopologyAuthoringError> {
        self.pending = Some(id);
        let result = callback(self)?;
        if self.pending != Some(id) {
            return Err(TopologyAuthoringError::ForeignHandle);
        }
        self.pending = None;
        Ok(result)
    }

    /// Associate a newly declared port with the attempt that issued its handle.
    pub(in crate::compiler) fn bind_port(
        &mut self,
        id: &PortId,
        declaration: DeclarationId,
    ) -> Result<(), TopologyAuthoringError> {
        if self.pending != Some(declaration) {
            return Err(TopologyAuthoringError::ForeignHandle);
        }
        self.ports
            .get_mut(id)
            .expect("newly inserted port")
            .declaration = Some(declaration);
        Ok(())
    }

    /// Verify the draft and generation together, even if a retry uses the same path.
    pub(in crate::compiler) fn accepts(&self, id: &PortId, declaration: DeclarationId) -> bool {
        self.pending.is_none()
            && self.ports.get(id).and_then(|p| p.declaration) == Some(declaration)
    }

    /// Stages one reaction declaration.
    pub fn add_reaction(
        &mut self,
        id: ReactionId,
        reactor: ReactorId,
        relations: impl IntoIterator<Item = ReactionRelation>,
        options: ReactionOptions,
    ) -> Result<(), TopologyBuildError> {
        let reaction = Reaction {
            id: id.clone(),
            reactor,
            relations: relations.into_iter().collect(),
            options,
        };
        insert_unique!(self.reactions, id, reaction, "reaction")
    }

    /// Stages one directed connection.
    pub fn add_connection(
        &mut self,
        id: BoundaryId,
        source: PortId,
        target: PortId,
        semantics: ConnectionSemantics,
    ) -> Result<(), TopologyBuildError> {
        let connection = Connection {
            id: id.clone(),
            source,
            target,
            semantics,
        };
        insert_unique!(self.connections, id, connection, "connection")
    }

    /// Stages one mode declaration.
    pub fn add_mode(
        &mut self,
        id: ModeId,
        reactor: ReactorId,
        parent: Option<ModeId>,
        initial: bool,
    ) -> Result<(), TopologyBuildError> {
        let mode = Mode {
            id: id.clone(),
            reactor,
            parent,
            initial,
        };
        insert_unique!(self.modes, id, mode, "mode")
    }

    /// Stages one Enclave and its root reactor.
    pub fn add_enclave(
        &mut self,
        id: StableEnclaveId,
        root: ReactorId,
    ) -> Result<(), TopologyBuildError> {
        let enclave = Enclave {
            id: id.clone(),
            root,
        };
        insert_unique!(self.enclaves, id, enclave, "enclave")
    }

    /// Stages one hierarchical placement group.
    pub fn add_placement_group(
        &mut self,
        id: PlacementGroupId,
        parent: Option<PlacementGroupId>,
    ) -> Result<(), TopologyBuildError> {
        let group = PlacementGroup {
            id: id.clone(),
            parent,
        };
        insert_unique!(self.placement_groups, id, group, "placement group")
    }

    /// Freeze raw compiler fixtures that have no draft handles.
    #[cfg(test)]
    pub(crate) fn finish(self) -> Result<ApplicationTopology, TopologyBuildError> {
        self.finish_with_identity(TopologyIdentity::allocate()?)
    }

    /// Drop draft generations before validation and structural comparison.
    pub(in crate::compiler) fn finish_with_identity(
        mut self,
        owner: TopologyIdentity,
    ) -> Result<ApplicationTopology, TopologyBuildError> {
        let ports = std::mem::take(&mut self.ports)
            .into_iter()
            .map(|(id, draft)| (id, draft.port))
            .collect();
        validation::validate_topology(&self, &ports)?;
        for reaction in self.reactions.values_mut() {
            reaction.canonicalize();
        }
        Ok(ApplicationTopology {
            declarations: Arc::new(Declarations {
                application_id: self.application_id,
                components: self.components,
                reactors: self.reactors,
                actions: self.actions,
                ports,
                reactions: self.reactions,
                connections: self.connections,
                modes: self.modes,
            }),
            owner,
            membership: self.membership,
            enclaves: self.enclaves,
            placement_groups: self.placement_groups,
        })
    }
}

mod validation;

/// Immutable target-neutral logical application structure.
pub struct ApplicationTopology {
    /// Process-local handle origin, independent of structural equality.
    pub(in crate::compiler) owner: TopologyIdentity,
    /// All placements use the same immutable declarations.
    declarations: Arc<Declarations>,
    /// Deployment membership, empty for an unplaced graph.
    membership: BTreeMap<ReactorId, ReactorPlacement>,
    /// Enclaves keyed by stable identity.
    enclaves: BTreeMap<StableEnclaveId, Enclave>,
    /// Placement groups keyed by stable identity.
    placement_groups: BTreeMap<PlacementGroupId, PlacementGroup>,
}

// Equivalent graphs can reuse a schedule. Handle checks still require the original draft.
impl PartialEq for ApplicationTopology {
    fn eq(&self, other: &Self) -> bool {
        self.declarations == other.declarations
            && self.membership == other.membership
            && self.enclaves == other.enclaves
            && self.placement_groups == other.placement_groups
    }
}

impl Eq for ApplicationTopology {}

/// Target-neutral records shared by independent deployment plans.
#[derive(Eq, PartialEq)]
struct Declarations {
    /// Stable application identity.
    application_id: ApplicationId,
    /// Components keyed by stable identity.
    components: BTreeMap<ComponentInstanceId, ComponentInstance>,
    /// Reactors keyed by stable identity.
    reactors: BTreeMap<ReactorId, Reactor>,
    /// Actions keyed by stable identity.
    actions: BTreeMap<ActionId, Action>,
    /// Ports keyed by stable identity.
    ports: BTreeMap<PortId, Port>,
    /// Reactions keyed by stable identity.
    reactions: BTreeMap<ReactionId, Reaction>,
    /// Connections keyed by stable identity.
    connections: BTreeMap<BoundaryId, Connection>,
    /// Modes keyed by stable identity.
    modes: BTreeMap<ModeId, Mode>,
}

/// Expose read access to the frozen declaration tables.
macro_rules! accessors {
    ($iter:ident, $get:ident, $field:ident $( . $child:ident )?, $id:ty, $item:ty) => {
        /// Iterates records in canonical stable-identity order.
        pub fn $iter(&self) -> impl Iterator<Item = (&$id, &$item)> {
            self.$field$(.$child)?.iter()
        }

        /// Looks up a record by stable identity.
        pub fn $get(&self, id: &$id) -> Option<&$item> {
            self.$field$(.$child)?.get(id)
        }
    };
}

impl ApplicationTopology {
    /// Keep the origin of instance handles independently of the declarations.
    pub fn identity(&self) -> crate::compiler::TopologyIdentity {
        self.owner
    }

    /// Returns stable reactor ranges grouped by explicit typed bank segments.
    ///
    /// Scalar declarations have no last identity. Bank declarations return their canonical first
    /// and last member identities without exposing any runtime or construction-order key. A
    /// singleton bank returns its sole identity as both first and last.
    pub fn reactors_debug_grouped(&self) -> Vec<(&ReactorId, Option<&ReactorId>)> {
        debug::ranges(
            self.reactors()
                .map(|(id, reactor)| (id, id.path(), reactor.bank())),
        )
    }

    /// Returns stable port ranges grouped by explicit typed bank segments.
    ///
    /// A singleton bank returns its sole identity as both first and last.
    pub fn ports_debug_grouped(&self) -> Vec<(&PortId, Option<&PortId>)> {
        debug::ranges(self.ports().map(|(id, port)| (id, id.path(), port.bank())))
    }

    /// Builds the structural parent graph using one stable representative per reactor bank.
    pub fn build_reactor_graph_grouped(&self) -> DiGraphMap<&ReactorId, ()> {
        debug::reactor_graph(self)
    }

    /// Render the reactor hierarchy and its connections as a standalone Lini diagram.
    /// The output embeds the stylesheet. Rendering an SVG requires the Lini CLI.
    pub fn create_lini_graph(&self) -> String {
        self.lini_diagram(crate::compiler::LiniLayout::Auto).main
    }

    /// Select a static layout and return the corresponding Lini documents.
    pub fn lini_diagram(
        &self,
        layout: crate::compiler::LiniLayout,
    ) -> crate::compiler::LiniDiagram {
        diagram::render(self, layout)
    }

    /// Expand Enclave choices using the placement groups of their reactors.
    ///
    /// Explicit choices override the default for the entire Enclave.
    /// Without a default, each group needs an explicit owner.
    /// All Enclaves that share a group must select the same Federate.
    pub fn place_enclaves(
        &self,
        default: Option<FederateId>,
        assignments: impl IntoIterator<Item = (StableEnclaveId, FederateId)>,
    ) -> Result<PlacementPlan, ResolveError> {
        resolved::place_enclaves(self, default, assignments)
    }

    /// Look up the resolved placement of a reactor. Logical graphs have none.
    pub fn membership(&self, id: &ReactorId) -> Option<&ReactorPlacement> {
        self.membership.get(id)
    }

    /// Share declarations and apply assignments to independent placement tables.
    pub(in crate::compiler) fn placed(
        &self,
        assignments: &BTreeMap<ComponentInstanceId, StableEnclaveId>,
    ) -> Result<Self, TopologyBuildError> {
        let mut graph = Self {
            owner: self.owner,
            declarations: Arc::clone(&self.declarations),
            membership: self.membership.clone(),
            enclaves: self.enclaves.clone(),
            placement_groups: self.placement_groups.clone(),
        };
        for (id, reactor) in &self.declarations.reactors {
            let enclave =
                validation::require(assignments, &reactor.component, id, "component placement")?;
            let group = PlacementGroupId::from_path(enclave.path().clone());
            graph
                .placement_groups
                .entry(group.clone())
                .or_insert_with(|| PlacementGroup {
                    id: group.clone(),
                    parent: None,
                });
            graph.membership.insert(
                id.clone(),
                ReactorPlacement {
                    enclave: enclave.clone(),
                    placement_group: Some(group),
                },
            );
            if reactor.parent.is_none() {
                graph
                    .enclaves
                    .entry(enclave.clone())
                    .or_insert_with(|| Enclave {
                        id: enclave.clone(),
                        root: id.clone(),
                    });
            }
        }
        validation::validate_layout(
            &graph.declarations.reactors,
            &graph.membership,
            &graph.enclaves,
            &graph.placement_groups,
            &graph.declarations.reactions,
            &graph.declarations.actions,
            &graph.declarations.ports,
        )?;
        Ok(graph)
    }

    /// Returns the application identity.
    pub fn application_id(&self) -> &ApplicationId {
        &self.declarations.application_id
    }

    accessors!(
        components,
        component,
        declarations.components,
        ComponentInstanceId,
        ComponentInstance
    );
    accessors!(reactors, reactor, declarations.reactors, ReactorId, Reactor);
    accessors!(actions, action, declarations.actions, ActionId, Action);
    accessors!(ports, port, declarations.ports, PortId, Port);
    accessors!(
        reactions,
        reaction,
        declarations.reactions,
        ReactionId,
        Reaction
    );
    accessors!(
        connections,
        connection,
        declarations.connections,
        BoundaryId,
        Connection
    );
    accessors!(modes, mode, declarations.modes, ModeId, Mode);
    accessors!(enclaves, enclave, enclaves, StableEnclaveId, Enclave);
    accessors!(
        placement_groups,
        placement_group,
        placement_groups,
        PlacementGroupId,
        PlacementGroup
    );
}

#[cfg(test)]
mod tests;
