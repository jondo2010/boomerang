//! Typed composition of compiler declarations without constructing runtime state.
mod binding;
mod component;
mod ports;
mod validation;
pub use binding::ArgumentBinding;
pub use component::ConfiguredComponent;
pub use ports::{ComponentPorts, PortView};
mod directory;
pub use directory::{
    ComponentTreeBuilder, ComponentWiring, InstanceDirectory, InstanceView, TreeNode,
};
mod import;
pub use import::*;

use super::*;
use std::borrow::Borrow;
use std::{collections::BTreeMap, marker::PhantomData, num::NonZeroU64};

tinymap::key_type!(
    /// A numeric position within one fixed-width bank, independent of field order.
    BankPosition
);

/// Allocate one dense slot per position after validating the declared width.
fn bank_slots<T: Default>(member: BankMember) -> tinymap::TinyMap<BankPosition, T> {
    (0..member.total()).map(|_| T::default()).collect()
}

/// Convert validated structural metadata to a local storage key.
fn position(member: BankMember) -> BankPosition {
    BankPosition::from(member.index() as usize)
}

/// Failure while authoring or validating an application topology.
#[derive(Debug, thiserror::Error)]
pub enum TopologyAuthoringError {
    /// The logical delay does not fit the scheduler's nanosecond clock.
    #[error("logical delay exceeds the scheduler range")]
    DelayOverflow,
    /// A component could not project its internal wiring.
    #[error("invalid wiring: {0}")]
    Wiring(String),
    /// A supplied identity is invalid.
    #[error(transparent)]
    InvalidStableId(#[from] InvalidStableId),
    /// The authoritative topology builder rejected a declaration.
    #[error(transparent)]
    Topology(#[from] TopologyBuildError),
    /// A typed interface did not match the configured ports.
    #[error(transparent)]
    Interface(#[from] DeclarationError),
    /// A handle belongs to another builder or an unsuccessful declaration.
    #[error("topology handle belongs to another builder or an unsuccessful declaration")]
    ForeignHandle,
}

/// Identifies the draft that issued a set of instance handles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TopologyIdentity(NonZeroU64);

/// A port belongs to one attempt in one draft. Failed attempts never return their number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct DeclarationId {
    /// Process-local draft identity.
    owner: TopologyIdentity,
    /// Sequence within this draft.
    generation: NonZeroU64,
}

impl TopologyIdentity {
    /// Allocate once per draft. Uniqueness requires no synchronization of application data.
    pub(super) fn allocate() -> Result<Self, TopologyBuildError> {
        super::try_new_owner().map(Self)
    }

    /// Check the origin of a configuration without comparing declarations.
    pub fn belongs_to(&self, graph: &ApplicationTopology) -> bool {
        *self == graph.owner
    }

    /// Check a handle after execution has released the graph.
    pub fn owns<P>(&self, instance: &Instance<P>) -> bool {
        *self == instance.owner
    }
}

/// A successfully declared component and its typed port bundle.
#[derive(Debug)]
pub struct Instance<P> {
    /// Identity of the declaring topology.
    pub(super) owner: TopologyIdentity,
    /// Stable path for implementation selection.
    pub(super) id: ComponentInstanceId,
    /// Ports returned by this component definition.
    pub ports: P,
}
impl<P> Instance<P> {
    /// Project a typed bundle while preserving the identity of this declaration.
    pub(in crate::compiler) fn project<Q>(&self, ports: Q) -> Instance<Q> {
        Instance {
            owner: self.owner,
            id: self.id.clone(),
            ports,
        }
    }

    /// Whether this instance was declared in this graph.
    pub fn belongs_to(&self, graph: &ApplicationTopology) -> bool {
        self.owner.belongs_to(graph)
    }
    /// Stable identity for implementation selection.
    pub fn id(&self) -> &ComponentInstanceId {
        &self.id
    }
}

/// A typed input port. Handles do not require any payload runtime traits.
#[derive(Debug)]
pub struct TopologyInput<T> {
    /// Stable identity of the input endpoint.
    id: PortId,
    /// Identity that distinguishes declarations with the same port path.
    declaration: DeclarationId,
    /// Keep the handle invariant in the payload type without storing a value.
    payload: PhantomData<fn(T) -> T>,
}
/// A typed output port. Handles do not require any payload runtime traits.
#[derive(Debug)]
pub struct TopologyOutput<T> {
    /// Stable identity of the output endpoint.
    id: PortId,
    /// Identity that distinguishes declarations with the same port path.
    declaration: DeclarationId,
    /// Keep the handle invariant in the payload type without storing a value.
    payload: PhantomData<fn(T) -> T>,
}
/// Implement shared port operations without trait bounds on the payload.
macro_rules! port_handle {
    ($handle:ident) => {
        impl<T> Clone for $handle<T> {
            fn clone(&self) -> Self {
                Self {
                    id: self.id.clone(),
                    declaration: self.declaration,
                    payload: PhantomData,
                }
            }
        }
        impl<T> $handle<T> {
            /// Check the issuing declaration before selecting this endpoint.
            pub fn belongs_to_draft(&self, draft: &TopologyDraft) -> bool {
                draft.builder.accepts(&self.id, self.declaration)
            }
            /// Stable identity of the declared port.
            pub fn id(&self) -> &PortId {
                &self.id
            }
        }
    };
}
port_handle!(TopologyInput);
port_handle!(TopologyOutput);

/// One typed connection awaiting an atomic topology update.
#[derive(Clone)]
pub struct PendingLink {
    /// Ordered endpoint identities and their declaration attempts.
    endpoints: [(PortId, DeclarationId); 2],
    /// Delivery policy for this edge.
    semantics: ConnectionSemantics,
}

impl PendingLink {
    /// Source of this connection in the declaring graph.
    pub fn source(&self) -> &PortId {
        &self.endpoints[0].0
    }
    /// Destination of this connection in the declaring graph.
    pub fn destination(&self) -> &PortId {
        &self.endpoints[1].0
    }
    /// Timing at the original boundary.
    pub fn semantics(&self) -> ConnectionSemantics {
        self.semantics
    }

    /// Apply a logical delay within the scheduler clock range.
    pub fn after(mut self, delay: std::time::Duration) -> Result<Self, TopologyAuthoringError> {
        let nanos =
            u64::try_from(delay.as_nanos()).map_err(|_| TopologyAuthoringError::DelayOverflow)?;
        let after = time::Duration::new(
            (nanos / 1_000_000_000) as i64,
            (nanos % 1_000_000_000) as i32,
        );
        self.semantics = ConnectionSemantics::Logical {
            after: (!delay.is_zero()).then_some(after),
        };
        Ok(self)
    }
    /// Retain the endpoint pair for [`TopologyDraft::connect`].
    pub fn connect<T>(from: &TopologyOutput<T>, to: &TopologyInput<T>) -> Self {
        Self {
            endpoints: [
                (from.id.clone(), from.declaration),
                (to.id.clone(), to.declaration),
            ],
            semantics: ConnectionSemantics::Logical { after: None },
        }
    }
    /// Retain the endpoint pair for [`TopologyDraft::forward_input`].
    pub fn forward_input<T>(from: &TopologyInput<T>, to: &TopologyInput<T>) -> Self {
        Self {
            endpoints: [
                (from.id.clone(), from.declaration),
                (to.id.clone(), to.declaration),
            ],
            semantics: ConnectionSemantics::Logical { after: None },
        }
    }
    /// Retain the endpoint pair for [`TopologyDraft::forward_output`].
    pub fn forward_output<T>(from: &TopologyOutput<T>, to: &TopologyOutput<T>) -> Self {
        Self {
            endpoints: [
                (from.id.clone(), from.declaration),
                (to.id.clone(), to.declaration),
            ],
            semantics: ConnectionSemantics::Logical { after: None },
        }
    }
}
/// Next ordinal for each ordered endpoint pair.
type Ordinals = BTreeMap<(PortId, PortId), u32>;

/// Compiler transaction for typed handles, graph records and configured implementations.
///
/// Connections require matching payload types and output-to-input direction:
/// ```compile_fail
/// use boomerang_builder::compiler::*;
/// fn mismatched(app: &mut TopologyDraft, out: &TopologyOutput<u32>, input: &TopologyInput<String>) {
///     app.connect(out, input).unwrap();
/// }
/// ```
/// ```compile_fail
/// use boomerang_builder::compiler::*;
/// fn reversed(app: &mut TopologyDraft, input: &TopologyInput<u32>, out: &TopologyOutput<u32>) {
///     app.connect(input, out).unwrap();
/// }
/// ```
#[derive(Debug)]
pub struct TopologyDraft {
    /// Compiler declarations for the current draft.
    builder: ApplicationTopologyBuilder,
    /// Last issued generation. This counter stays outside the rollback boundary.
    generation: u64,
    /// Next connection ordinal for each ordered pair of endpoints.
    connections: Ordinals,
    /// Implementations available for component selection.
    catalog: ImplementationCatalog,
    /// Bindings between instances and selected implementations.
    selections: Vec<ImplementationBinding>,
}
/// Root ports and the complete directory of successfully declared interfaces.
pub type ComponentTree<P> = (Instance<P>, InstanceDirectory);

/// Changes that become visible together after successful port projection.
struct Installation {
    /// New declarations and connections in this transaction.
    graph: ApplicationTopologyBuilder,
    /// Descriptors absent from the committed catalog.
    catalog: ImplementationCatalog,
    /// Implementation choices for the new instances.
    selections: Vec<ImplementationBinding>,
}

impl Installation {
    /// Check compatibility against both earlier installations and this transaction.
    fn select(
        &mut self,
        committed: &ImplementationCatalog,
        instance: &Instance<ComponentPorts>,
        component: &ConfiguredComponent,
    ) -> Result<(), DeclarationError> {
        self.selections.push(component.register_addition(
            instance.id.clone(),
            committed,
            &mut self.catalog,
        )?);
        Ok(())
    }
}

impl TopologyDraft {
    /// Return the identity that owns the issued handles.
    pub fn identity(&self) -> TopologyIdentity {
        self.builder.owner
    }
    /// Begin an application using its canonical stable identity.
    pub fn new(application: impl Into<Box<str>>) -> Result<Self, TopologyAuthoringError> {
        Ok(Self {
            builder: ApplicationTopologyBuilder::new(application)?,
            generation: 0,
            connections: BTreeMap::new(),
            catalog: ImplementationCatalog::new(),
            selections: Vec::new(),
        })
    }
    /// Install a configured root and select its implementation for compilation.
    pub fn install(
        &mut self,
        name: &str,
        component: &ConfiguredComponent,
    ) -> Result<Instance<ComponentPorts>, TopologyAuthoringError> {
        self.install_projected(name, component, Ok)
    }

    /// Commit the projection and implementation selection together for one root.
    pub(in crate::compiler) fn install_projected<P>(
        &mut self,
        name: &str,
        component: &ConfiguredComponent,
        project: impl FnOnce(Instance<ComponentPorts>) -> Result<P, DeclarationError>,
    ) -> Result<P, TopologyAuthoringError> {
        if name.contains('/') {
            return Err(TopologyAuthoringError::Wiring(
                "expected a root name".into(),
            ));
        }
        component.check_children(name, None)?;
        let id = ComponentInstanceId::from_path(StablePath::from_name(name)?);
        let (installation, instance) = self.stage_root(id, component)?;
        self.commit_installation(installation, Ordinals::new(), || project(instance))
    }

    /// Install one complete tree and project its root ports before publishing any changes.
    /// The tree must contain exactly one root and all intermediate parents.
    pub fn install_tree<P>(
        &mut self,
        tree: &ComponentTreeBuilder<impl Sized, impl Borrow<ConfiguredComponent>>,
        project: impl FnOnce(&ComponentPorts) -> Result<P, DeclarationError>,
    ) -> Result<ComponentTree<P>, TopologyAuthoringError> {
        let mut components = tree.ordered();
        let (key, root) = components
            .next()
            .ok_or_else(|| TopologyAuthoringError::Wiring("component tree has no root".into()))?;
        let (mut installation, instance) =
            self.stage_root(root.id.clone(), root.component.borrow())?;
        let mut instances = InstanceDirectory::default();
        let mut installed = tinymap::TinySecondaryMap::new();
        let root_key = instances.insert(root.path.clone(), root.name.clone(), None, None, instance);
        installed.insert(key, root_key);
        let mut links = Vec::new();
        for (key, node) in components {
            let parent = node.parent.ok_or_else(|| {
                TopologyAuthoringError::Wiring(format!(
                    "multiple component roots: {} and {}",
                    root.name, node.name
                ))
            })?;
            let parent = installed[parent];
            let parent_id =
                ReactorId::from_path(instances.at(parent).instance().id().path().clone());
            let instance = self.declare_component(
                &mut installation.graph,
                node.id.clone(),
                Some(parent_id),
                node.bank.as_ref().map(|p| p.member),
                node.scope.clone(),
                node.component.borrow(),
            )?;
            installation.select(&self.catalog, &instance, node.component.borrow())?;
            let child = instances.insert(
                node.path.clone(),
                node.name.clone(),
                Some(parent),
                node.bank.clone(),
                instance,
            );
            installed.insert(key, child);
        }
        for (key, node) in tree.ordered() {
            node.component
                .borrow()
                .check_children(&node.path, Some(instances.at(installed[key])))?;
        }
        for (key, node) in tree.ordered() {
            let Some(wire) = node.wire else { continue };
            links.extend(
                wire(instances.at(installed[key]))
                    .map_err(|e| TopologyAuthoringError::Wiring(format!("{}: {e}", node.path)))?,
            );
        }
        let updates = self.stage_links(&mut installation.graph, links)?;
        let root = instances.at(root_key).instance();
        let selected = self.commit_installation(installation, updates, || {
            project(&root.ports).map(|ports| root.project(ports))
        })?;
        Ok((selected, instances))
    }

    /// Start either form of installation without allocating an instance directory.
    fn stage_root(
        &mut self,
        id: ComponentInstanceId,
        component: &ConfiguredComponent,
    ) -> Result<(Installation, Instance<ComponentPorts>), TopologyAuthoringError> {
        let mut installation = Installation {
            graph: self.builder.additions(),
            catalog: ImplementationCatalog::new(),
            selections: Vec::new(),
        };
        let instance =
            self.declare_component(&mut installation.graph, id, None, None, None, component)?;
        installation.select(&self.catalog, &instance, component)?;
        Ok((installation, instance))
    }

    /// Commit the graph only if projection succeeds. Failed attempts retain their generation.
    fn commit_installation<P>(
        &mut self,
        installation: Installation,
        updates: Ordinals,
        project: impl FnOnce() -> Result<P, DeclarationError>,
    ) -> Result<P, TopologyAuthoringError> {
        let projected = self.builder.commit(installation.graph, || {
            project().map_err(TopologyAuthoringError::from)
        })?;
        self.connections.extend(updates);
        self.catalog.extend(installation.catalog);
        self.selections.extend(installation.selections);
        Ok(projected)
    }

    /// Add one declaration to the current transaction. Only the generation survives failure.
    fn declare_component(
        &mut self,
        staged: &mut ApplicationTopologyBuilder,
        component: ComponentInstanceId,
        parent: Option<ReactorId>,
        bank: Option<BankMember>,
        scope: Option<ModeId>,
        definition: &ConfiguredComponent,
    ) -> Result<Instance<ComponentPorts>, TopologyAuthoringError> {
        let root = ReactorId::from_path(component.path().clone());
        let descriptor = definition.descriptor();
        if self.builder.contains_component(&component) {
            return Err(TopologyBuildError::DuplicateIdentity {
                kind: "component",
                id: component.to_string(),
            }
            .into());
        }
        let instance = staged.add_component(ComponentInstance::from_ids(
            component.clone(),
            descriptor.contract_id().clone(),
            descriptor.contract_version(),
        ))?;
        staged.add_logical_reactor(Reactor::new(root.clone(), component, parent, bank, scope))?;
        for (position, name, kind) in [
            (0, "__startup", ActionKind::Startup),
            (1, "__shutdown", ActionKind::Shutdown),
        ] {
            staged.add_action(
                ActionId::from_path(root.path().append_name(name)?),
                root.clone(),
                kind,
                position,
                None,
            )?;
        }
        let generation = self
            .generation
            .checked_add(1)
            .and_then(NonZeroU64::new)
            .ok_or(TopologyBuildError::IdentityExhausted)?;
        self.generation = generation.get();
        let declaration = DeclarationId {
            owner: self.builder.owner,
            generation,
        };
        let ports = definition.declare(staged, root, declaration)?;
        Ok(instance.project(ports))
    }
    /// Connect matching payloads with an immediate logical connection.
    pub fn connect<T>(
        &mut self,
        output: &TopologyOutput<T>,
        input: &TopologyInput<T>,
    ) -> Result<(), TopologyAuthoringError> {
        self.connect_with_semantics(output, input, ConnectionSemantics::Logical { after: None })
    }
    /// Connect typed ports after a logical delay. Zero preserves same-tag delivery.
    pub fn connect_after<T>(
        &mut self,
        output: &TopologyOutput<T>,
        input: &TopologyInput<T>,
        delay: std::time::Duration,
    ) -> Result<(), TopologyAuthoringError> {
        self.connect_batch([PendingLink::connect(output, input).after(delay)?])
    }

    /// Connect matching payloads with explicit logical or physical timing semantics.
    pub fn connect_with_semantics<T>(
        &mut self,
        output: &TopologyOutput<T>,
        input: &TopologyInput<T>,
        semantics: ConnectionSemantics,
    ) -> Result<(), TopologyAuthoringError> {
        let mut link = PendingLink::connect(output, input);
        link.semantics = semantics;
        self.connect_batch([link])
    }

    /// Forward a parent input to a direct child's input at the same logical tag.
    pub fn forward_input<T>(
        &mut self,
        parent: &TopologyInput<T>,
        child: &TopologyInput<T>,
    ) -> Result<(), TopologyAuthoringError> {
        self.connect_batch([PendingLink::forward_input(parent, child)])
    }

    /// Forward a direct child's output to the parent output at the same logical tag.
    pub fn forward_output<T>(
        &mut self,
        child: &TopologyOutput<T>,
        parent: &TopologyOutput<T>,
    ) -> Result<(), TopologyAuthoringError> {
        self.connect_batch([PendingLink::forward_output(child, parent)])
    }

    /// Publish all links together, preserving ordinals on failure.
    pub fn connect_batch(
        &mut self,
        links: impl IntoIterator<Item = PendingLink>,
    ) -> Result<(), TopologyAuthoringError> {
        let mut staged = self.builder.additions();
        let updates = self.stage_links(&mut staged, links)?;
        self.builder
            .commit(staged, || Ok::<_, TopologyAuthoringError>(()))?;
        self.connections.extend(updates);
        Ok(())
    }

    /// Only affected pairs need a temporary ordinal.
    fn stage_links(
        &self,
        staged: &mut ApplicationTopologyBuilder,
        links: impl IntoIterator<Item = PendingLink>,
    ) -> Result<Ordinals, TopologyAuthoringError> {
        let mut updates = Ordinals::new();
        for PendingLink {
            endpoints,
            semantics,
        } in links
        {
            for (id, declaration) in &endpoints {
                if declaration.owner != self.builder.owner
                    || !(staged.accepts(id, *declaration) || self.builder.accepts(id, *declaration))
                {
                    return Err(TopologyAuthoringError::ForeignHandle);
                }
            }
            let [(source, _), (target, _)] = endpoints;
            let pair = (source.clone(), target.clone());
            let ordinal = updates
                .get(&pair)
                .or_else(|| self.connections.get(&pair))
                .copied()
                .unwrap_or(0);
            let path = StablePath::from_name("boundary")?
                .append_name(source.to_canonical_string())?
                .append_name(target.to_canonical_string())?
                .append_name(format!("c{ordinal}"))?;
            staged.add_connection(BoundaryId::from_path(path), source, target, semantics)?;
            // No graph can contain enough connections to exhaust this counter in memory.
            updates.insert(pair, ordinal + 1);
        }
        Ok(updates)
    }
    /// Validate the graph and retain its implementation catalog and selections.
    pub fn finish(self) -> Result<crate::authoring::AuthoredApplication, TopologyAuthoringError> {
        Ok(crate::authoring::AuthoredApplication {
            topology: self.builder.finish()?,
            catalog: self.catalog,
            selections: self.selections,
            bindings: Default::default(),
        })
    }

    /// Freeze only the structural graph for independent placement or external binding.
    pub fn finish_topology(self) -> Result<ApplicationTopology, TopologyAuthoringError> {
        Ok(self.builder.finish()?)
    }
}
