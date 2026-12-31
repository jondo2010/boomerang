//! Typed composition of compiler declarations without constructing runtime state.
mod import;
pub use import::*;

use super::*;
use std::{
    collections::BTreeMap,
    marker::PhantomData,
    num::NonZeroU64,
    sync::atomic::{AtomicU64, Ordering},
};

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

/// A component's target-neutral declarations and typed public port surface.
pub trait ComponentDefinition {
    /// Public ports returned after successful declaration.
    type Ports;
    /// Stable component contract and version.
    fn contract(&self) -> (&str, u64);
    /// Declare component members; no runtime state is required.
    fn declare(
        &self,
        topology: &mut ComponentTopology<'_>,
    ) -> Result<Self::Ports, TopologyAuthoringError>;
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
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| TopologyBuildError::IdentityExhausted)?;
        Ok(Self(
            NonZeroU64::new(id).expect("draft identities start at one"),
        ))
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
    fn project<Q>(&self, ports: Q) -> Instance<Q> {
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

/// An enclave declared by one particular authoring builder.
#[derive(Clone, Debug)]
pub struct TopologyEnclave {
    /// Identity that ties this enclave to its topology draft.
    owner: TopologyIdentity,
    /// Stable identity of the destination enclave.
    id: StableEnclaveId,
    /// Placement group for components assigned to this enclave.
    placement: PlacementGroupId,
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
    /// Origin of all handles issued by this draft.
    owner: TopologyIdentity,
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
pub type ComponentTree<P> = (Instance<P>, BTreeMap<String, Instance<ComponentPorts>>);
impl TopologyDraft {
    /// Return the identity that owns the issued handles.
    pub fn identity(&self) -> TopologyIdentity {
        self.owner
    }
    /// Begin an application using its canonical stable identity.
    pub fn new(application: impl Into<Box<str>>) -> Result<Self, TopologyAuthoringError> {
        Ok(Self {
            builder: ApplicationTopologyBuilder::new(application)?,
            owner: TopologyIdentity::allocate()?,
            generation: 0,
            connections: BTreeMap::new(),
            catalog: ImplementationCatalog::new(),
            selections: Vec::new(),
        })
    }
    /// Compiler fixtures can populate raw records before final validation.
    pub fn records(&mut self) -> &mut ApplicationTopologyBuilder {
        &mut self.builder
    }

    /// Declare a complete component tree in parent-first order. Publish only after validation.
    pub fn component_tree<'a, P>(
        &mut self,
        root: &str,
        components: impl IntoIterator<Item = (&'a str, &'a ConfiguredComponent)>,
        project: impl FnOnce(&ComponentPorts) -> Result<P, DeclarationError>,
    ) -> Result<ComponentTree<P>, TopologyAuthoringError> {
        self.component_tree_with_links(root, components, project, |_| Ok(Vec::new()))
    }

    /// Declare a complete component tree in parent-first order. Publish only after validation.
    pub fn component_tree_with_links<'a, P>(
        &mut self,
        root: &str,
        components: impl IntoIterator<Item = (&'a str, &'a ConfiguredComponent)>,
        project: impl FnOnce(&ComponentPorts) -> Result<P, DeclarationError>,
        wire: impl FnOnce(
            &BTreeMap<String, Instance<ComponentPorts>>,
        ) -> Result<Vec<PendingLink>, TopologyAuthoringError>,
    ) -> Result<ComponentTree<P>, TopologyAuthoringError> {
        let mut staged = self.builder.additions();
        let mut catalog = ImplementationCatalog::new();
        let mut selections = Vec::new();
        let mut instances = BTreeMap::new();
        for (path, component) in components {
            let id = ReactorDeclaration::instance_id(path)?;
            selections.push(component.register_addition(id, &self.catalog, &mut catalog)?);
            let instance = if let Some((parent, child)) = path.rsplit_once('/') {
                let parent = instances
                    .get(parent)
                    .ok_or(TopologyAuthoringError::ForeignHandle)?;
                self.stage_child(&mut staged, parent, child, component)?
            } else {
                self.declare_component(
                    &mut staged,
                    StablePath::from_name(path)?,
                    None,
                    component,
                    None,
                )?
            };
            instances.insert(path.to_owned(), instance);
        }
        let instance = instances
            .get(root)
            .ok_or(TopologyAuthoringError::ForeignHandle)?;
        let updates = self.stage_links(&mut staged, wire(&instances)?)?;
        let selected = self.builder.commit(staged, || {
            project(&instance.ports)
                .map(|ports| instance.project(ports))
                .map_err(TopologyAuthoringError::from)
        })?;
        self.connections.extend(updates);
        self.catalog.extend(catalog);
        self.selections.extend(selections);
        Ok((selected, instances))
    }

    /// Declare an instance without choosing an execution domain.
    pub fn instance<D: ComponentDefinition>(
        &mut self,
        name: &str,
        definition: D,
    ) -> Result<Instance<D::Ports>, TopologyAuthoringError> {
        let mut staged = self.builder.additions();
        let instance = self.declare_component(
            &mut staged,
            StablePath::from_name(name)?,
            None,
            definition,
            None,
        )?;
        self.builder.commit(staged, || Ok(instance))
    }

    /// Project a configured child under a parent from this graph.
    pub fn child<P>(
        &mut self,
        parent: &Instance<P>,
        name: &str,
        definition: &ConfiguredComponent,
    ) -> Result<Instance<ComponentPorts>, TopologyAuthoringError> {
        let mut staged = self.builder.additions();
        let instance = self.stage_child(&mut staged, parent, name, definition)?;
        self.builder.commit(staged, || Ok(instance))
    }

    /// Resolve a parent from this tree or an earlier committed declaration.
    fn stage_child<P>(
        &mut self,
        staged: &mut ApplicationTopologyBuilder,
        parent: &Instance<P>,
        name: &str,
        definition: &ConfiguredComponent,
    ) -> Result<Instance<ComponentPorts>, TopologyAuthoringError> {
        if self.owner != parent.owner {
            return Err(TopologyAuthoringError::ForeignHandle);
        }
        self.declare_component(
            staged,
            import::port_path(parent.id.path(), name)?,
            Some((ReactorId::from_path(parent.id.path().clone()), name)),
            definition,
            None,
        )
    }

    /// Declare a shared enclave whose root component will have the given name.
    pub fn enclave(&mut self, root_name: &str) -> Result<TopologyEnclave, TopologyAuthoringError> {
        let path = StablePath::from_name(root_name)?;
        let id = StableEnclaveId::from_path(path.clone());
        let placement = PlacementGroupId::from_path(
            StablePath::from_name("placement")?.append_name(path.to_string())?,
        );
        let mut staged = self.builder.additions();
        staged.add_enclave(id.clone(), ReactorId::from_path(path))?;
        staged.add_placement_group(placement.clone(), None)?;
        self.builder.commit(staged, || {
            Ok(TopologyEnclave {
                owner: self.owner,
                id,
                placement,
            })
        })
    }
    /// Declare a component atomically, returning its typed ports on success.
    pub fn component<D: ComponentDefinition>(
        &mut self,
        name: &str,
        definition: D,
        enclave: &TopologyEnclave,
    ) -> Result<D::Ports, TopologyAuthoringError> {
        let mut staged = self.builder.additions();
        let instance = self.declare_component(
            &mut staged,
            StablePath::from_name(name)?,
            None,
            definition,
            Some(enclave),
        )?;
        self.builder.commit(staged, || Ok(instance.ports))
    }
    /// Add one declaration to the current transaction. Only the generation survives failure.
    fn declare_component<D: ComponentDefinition>(
        &mut self,
        staged: &mut ApplicationTopologyBuilder,
        path: StablePath,
        parent: Option<(ReactorId, &str)>,
        definition: D,
        enclave: Option<&TopologyEnclave>,
    ) -> Result<Instance<D::Ports>, TopologyAuthoringError> {
        if enclave.is_some_and(|e| self.owner != e.owner) {
            return Err(TopologyAuthoringError::ForeignHandle);
        }
        let root = ReactorId::from_path(path.clone());
        let component = ComponentInstanceId::from_path(path);
        let (contract, version) = definition.contract();
        if self.builder.contains_component(&component) {
            return Err(TopologyBuildError::DuplicateIdentity {
                kind: "component",
                id: component.to_string(),
            }
            .into());
        }
        staged.add_component(ComponentInstance::from_ids(
            component.clone(),
            ContractId::new(contract)?,
            version,
        ))?;
        let mut bank = None;
        let mut scope = None;
        if let Some((id, name)) = &parent {
            let parent_id = ComponentInstanceId::from_path(id.path().clone());
            if let Some(decl) = staged
                .declaration(&parent_id)
                .or_else(|| self.builder.declaration(&parent_id))
            {
                bank = decl.bank(name)?;
                for field in &decl.fields {
                    if let ReactorField::ScopedChild(n, mode) = field {
                        if n == name {
                            scope = Some(ModeId::from_path(id.path().append_name(mode.as_str())?));
                        }
                    }
                }
            }
        }
        let parent = parent.map(|(id, _)| id);
        if let Some(enclave) = enclave {
            staged.add_reactor(Reactor::placed(
                root.clone(),
                component.clone(),
                parent,
                None,
                enclave.id.clone(),
                Some(enclave.placement.clone()),
                None,
            ))?;
        } else {
            staged.add_logical_reactor(Reactor::new(
                root.clone(),
                component.clone(),
                parent,
                bank,
                scope,
            ))?;
        }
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
            owner: self.owner,
            generation,
        };
        let result = staged.declare(declaration, |builder| {
            definition.declare(&mut ComponentTopology {
                builder,
                root,
                declaration,
            })
        })?;
        Ok(Instance {
            owner: self.owner,
            id: component,
            ports: result,
        })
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
                if declaration.owner != self.owner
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
    /// Freeze the graph and its instance bindings together.
    pub fn finish_configured(
        self,
    ) -> Result<
        (
            ApplicationTopology,
            ImplementationCatalog,
            Vec<ImplementationBinding>,
        ),
        TopologyAuthoringError,
    > {
        let graph = self.builder.finish_with_identity(self.owner)?;
        Ok((graph, self.catalog, self.selections))
    }
    /// Validate and produce the authoritative canonical topology.
    pub fn finish(self) -> Result<ApplicationTopology, TopologyAuthoringError> {
        Ok(self.finish_configured()?.0)
    }
}

/// Declaration context for one component, backed by the compiler's existing builder.
pub struct ComponentTopology<'a> {
    /// Staged topology that receives this component.
    builder: &'a mut ApplicationTopologyBuilder,
    /// Root reactor that owns the component ports.
    root: ReactorId,
    /// Origin shared by all handles from this declaration.
    declaration: DeclarationId,
}
impl ComponentTopology<'_> {
    /// Stable identity of this component's root reactor.
    pub fn root(&self) -> &ReactorId {
        &self.root
    }
    /// Add records to this transaction. The compiler validates cross-references at freeze time.
    pub fn builder(&mut self) -> &mut ApplicationTopologyBuilder {
        self.builder
    }
    /// Register a scalar port or bank member under the root reactor.
    fn port(
        &mut self,
        name: &str,
        direction: PortDirection,
        position: u32,
        bank: Option<BankMember>,
    ) -> Result<PortId, TopologyAuthoringError> {
        let id = PortId::from_path(if bank.is_some() {
            import::port_path(self.root.path(), name)?
        } else {
            self.root.path().append_name(name)?
        });
        self.builder.add_port(
            id.clone(),
            self.root.clone(),
            direction,
            bank,
            position,
            None,
        )?;
        self.builder.bind_port(&id, self.declaration)?;
        Ok(id)
    }
    /// Declare a scalar input and return its typed handle.
    pub fn input<T>(
        &mut self,
        name: &str,
        position: u32,
    ) -> Result<TopologyInput<T>, TopologyAuthoringError> {
        Ok(TopologyInput {
            id: self.port(name, PortDirection::Input, position, None)?,
            declaration: self.declaration,
            payload: PhantomData,
        })
    }
    /// Declare a scalar output and return its typed handle.
    pub fn output<T>(
        &mut self,
        name: &str,
        position: u32,
    ) -> Result<TopologyOutput<T>, TopologyAuthoringError> {
        Ok(TopologyOutput {
            id: self.port(name, PortDirection::Output, position, None)?,
            declaration: self.declaration,
            payload: PhantomData,
        })
    }
}
