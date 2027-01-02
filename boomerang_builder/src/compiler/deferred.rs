//! Resolve root implementations and incoming edges before lowering a fresh topology.
//! Installation data and typed port adapters belong to the caller.
use super::*;
use crate::authoring::{BankProjection, BankResource};
use std::{
    any::TypeId,
    collections::{BTreeMap, BTreeSet},
};
use TopologyAuthoringError::{ForeignHandle, Wiring};

/// Static port declarations for a reusable interface, in declaration order.
#[derive(Default, PartialEq, Eq)]
pub struct InterfaceFields {
    /// Each field retains its bank position through deferred implementation selection.
    entries: Vec<(ReactorField, Option<BankProjection>)>,
}

impl InterfaceFields {
    /// Declare a single public endpoint.
    pub fn push(&mut self, field: ReactorField) {
        self.entries.push((field, None));
    }

    /// Expand a fixed bank of scalar ports or grouped interfaces from one member shape.
    pub fn bank(
        &mut self,
        name: &str,
        width: usize,
        declare: impl FnOnce(&mut Self) -> Result<(), DeclarationError>,
    ) -> Result<(), DeclarationError> {
        if width == 0 {
            return Ok(());
        }
        u32::try_from(width)?;
        let mut shape = Self::default();
        declare(&mut shape)?;
        let segment = name.matches('.').count();
        for index in 0..width {
            for (field, nested) in &shape.entries {
                if nested.is_some() {
                    return Err(DeclarationError::InvalidBank(name.into()));
                }
                let mut concrete = field.clone();
                let path = match &mut concrete {
                    ReactorField::Input(path, _) | ReactorField::Output(path, _) => path,
                    _ => return Err(DeclarationError::Port(field.name().into())),
                };
                if !path
                    .strip_prefix(name)
                    .is_some_and(|suffix| suffix.is_empty() || suffix.starts_with('.'))
                {
                    return Err(DeclarationError::Port(path.clone()));
                }
                let projection = BankProjection::new(field.name().into(), segment, index, width)?;
                *path = projection.path();
                self.entries.push((concrete, Some(projection)));
            }
        }
        Ok(())
    }
}

/// Substitution requires both an interface identity and an identical ordered port shape.
#[derive(PartialEq, Eq)]
pub struct Contract {
    /// Descriptor name and version for the configuration-free root.
    descriptor: (&'static str, u64),
    /// Only published contracts allow substitution across Rust interface types.
    identity: Identity,
    /// Port names, directions and local and stable payload identities.
    fields: InterfaceFields,
}

/// A unit interface identifies only the original implementation.
#[derive(PartialEq, Eq)]
enum Identity {
    /// Published name and version.
    Published(&'static str, u64),
    /// Shared Rust interface.
    Local(TypeId),
    /// Unit interface restricted to one implementation.
    Anonymous(TypeId),
}

impl Contract {
    /// Identify a static interface before invoking any implementation configuration.
    pub fn new<P: 'static>(
        published: Option<(&'static str, u64)>,
        implementation: Option<TypeId>,
        fields: InterfaceFields,
    ) -> Result<Self, TopologyAuthoringError> {
        let identity = match published {
            Some((name, version)) => Identity::Published(name, version),
            None if TypeId::of::<P>() == TypeId::of::<()>() => {
                Identity::Anonymous(implementation.ok_or_else(|| {
                    Wiring("an anonymous interface requires a concrete default".into())
                })?)
            }
            None => Identity::Local(TypeId::of::<P>()),
        };
        Ok(Self {
            descriptor: published.unwrap_or((std::any::type_name::<P>(), 1)),
            identity,
            fields,
        })
    }
}

/// An unexpanded root and an optional repeatable installation.
struct Root<I> {
    /// Stable name in every expansion.
    path: String,
    /// Required implementation interface.
    contract: Contract,
    /// Construct a fresh installation for each deployment.
    default: Option<Box<dyn Fn() -> I>>,
}

/// A validated application with opaque installation data I and per-port authoring data A.
pub struct ApplicationDeclaration<I, A> {
    /// Original draft identity for rejecting foreign handles.
    identity: TopologyIdentity,
    /// All declared roots, including excluded providers.
    roots: BTreeMap<ComponentInstanceId, Root<I>>,
    /// Edges in declaration order.
    links: Vec<PendingLink>,
    /// Root and local field for each logical endpoint.
    directory: BTreeMap<PortId, (ComponentInstanceId, String, A)>,
}

/// Check root declarations against the regular topology draft before selecting implementations.
pub struct Draft<I, A> {
    /// Issuer of typed handles.
    topology: TopologyDraft,
    /// Pending application until all edges pass validation.
    application: ApplicationDeclaration<I, A>,
}

impl<I, A: Default> Draft<I, A> {
    /// Start one reusable application.
    pub fn new(name: &str) -> Result<Self, TopologyAuthoringError> {
        let topology = TopologyDraft::new(name)?;
        let application = ApplicationDeclaration {
            identity: topology.identity(),
            roots: BTreeMap::new(),
            links: Vec::new(),
            directory: BTreeMap::new(),
        };
        Ok(Self {
            topology,
            application,
        })
    }

    /// Declare a root without expanding its children.
    pub fn declare<P>(
        &mut self,
        path: &str,
        contract: Contract,
        default: Option<Box<dyn Fn() -> I>>,
        project: impl FnOnce(&ComponentPorts) -> Result<P, DeclarationError>,
    ) -> Result<Instance<P>, TopologyAuthoringError> {
        let mut reactor = crate::authoring::ReactorBuilder::new(contract.descriptor.0, path)?;
        for (field, projection) in &contract.fields.entries {
            if let Some(projection) = projection {
                let resource = match field {
                    ReactorField::Input(_, schema) => BankResource::Input(*schema),
                    ReactorField::Output(_, schema) => BankResource::Output(*schema),
                    _ => return Err(DeclarationError::Port(field.name().into()).into()),
                };
                reactor.register_bank_member(resource, projection.clone())?;
            } else {
                reactor.field(field.clone())?;
            }
        }
        let component = reactor.resolve_version(contract.descriptor.1, Default::default(), &[])?;
        let (instance, ports) = self.topology.install_projected(path, &component, |root| {
            let projected = root.project(project(&root.ports)?);
            Ok((projected, root.ports))
        })?;
        let id = instance.id();
        for (name, port, _) in ports.endpoints() {
            self.application
                .directory
                .insert(port.clone(), (id.clone(), name.into(), A::default()));
        }
        self.application.roots.insert(
            id.clone(),
            Root {
                path: path.into(),
                contract,
                default,
            },
        );
        Ok(instance)
    }

    /// Enumerate the static interface of a root without installation.
    pub fn fields<P>(
        &self,
        instance: &Instance<P>,
    ) -> Result<impl ExactSizeIterator<Item = &ReactorField>, TopologyAuthoringError> {
        if !self.application.identity.owns(instance) {
            return Err(ForeignHandle);
        }
        Ok(self
            .application
            .roots
            .get(instance.id())
            .ok_or(ForeignHandle)?
            .contract
            .fields
            .entries
            .iter()
            .map(|(field, _)| field))
    }

    /// Find the declaration data for a static field of this draft.
    pub fn adapter(&self, id: &PortId) -> Result<&A, TopologyAuthoringError> {
        self.application
            .directory
            .get(id)
            .map(|(_, _, data)| data)
            .ok_or(ForeignHandle)
    }

    /// Check a typed selector before associating a provider with it.
    pub fn input<T>(&self, port: &TopologyInput<T>) -> Result<&A, TopologyAuthoringError> {
        if !port.belongs_to_draft(&self.topology) {
            return Err(ForeignHandle);
        }
        self.adapter(port.id())
    }

    /// Verify the origin of a publication selector.
    pub fn output<T>(&self, port: &TopologyOutput<T>) -> Result<(), TopologyAuthoringError> {
        port.belongs_to_draft(&self.topology)
            .then_some(())
            .ok_or(ForeignHandle)
    }

    /// Keep only successfully validated batches.
    pub fn connect(&mut self, links: Vec<PendingLink>) -> Result<(), TopologyAuthoringError> {
        self.topology.connect_batch(links.clone())?;
        self.application.links.extend(links);
        Ok(())
    }

    /// Freeze requirements after ordinary topology validation.
    pub fn finish(self) -> Result<ApplicationDeclaration<I, A>, TopologyAuthoringError> {
        self.topology.finish_topology()?;
        Ok(self.application)
    }
}

/// Per-execution overrides and root inclusion.
pub struct Selection<'a, I, A> {
    /// Shared declaration.
    application: &'a ApplicationDeclaration<I, A>,
    /// Absent means include every root.
    included: Option<BTreeSet<ComponentInstanceId>>,
    /// One-shot implementation choices.
    choices: BTreeMap<ComponentInstanceId, I>,
}

impl<I, A> ApplicationDeclaration<I, A> {
    /// Identify the declaration that issued the root handles.
    pub fn identity(&self) -> TopologyIdentity {
        self.identity
    }

    /// Original root contracts, including providers replaced before expansion.
    pub fn contracts(&self) -> impl Iterator<Item = (&ComponentInstanceId, (&'static str, u64))> {
        self.roots
            .iter()
            .map(|(id, root)| (id, root.contract.descriptor))
    }

    /// Start a selection with every declared default.
    pub fn select(&self) -> Selection<'_, I, A> {
        Selection {
            application: self,
            included: None,
            choices: BTreeMap::new(),
        }
    }
}

/// Root selection and connections before implementation expansion.
pub struct Boundary {
    /// Selected roots include their complete component trees.
    pub roots: BTreeSet<ComponentInstanceId>,
    /// Incoming deliveries and outgoing publications with a structural return path.
    pub observations: BTreeSet<ObservationPoint>,
    /// All declared edges, including paths through excluded roots.
    pub edges: Vec<RootEdge>,
}

/// Stable root endpoints and timing of a declared connection.
pub struct RootEdge {
    /// Owner of the publication.
    pub from: ComponentInstanceId,
    /// Owner of the delivery.
    pub to: ComponentInstanceId,
    /// Original port identities and transfer semantics.
    pub link: PendingLink,
}

/// A logical edge whose producer lies outside the execution boundary.
pub struct Incoming<'a, A> {
    /// Declared destination, before substitution.
    pub destination: &'a PortId,
    /// Installation path of the selected receiver.
    pub path: &'a str,
    /// Local input field.
    pub input: &'a str,
    /// Data attached to this endpoint during authoring.
    pub adapter: &'a A,
}

impl<I, A> ApplicationDeclaration<I, A> {
    /// Allocate an auxiliary source path without shadowing a declared root.
    pub fn available_name(&self, mut name: String) -> Result<String, TopologyAuthoringError> {
        while self
            .roots
            .contains_key(&ReactorDeclaration::instance_id(&name)?)
        {
            name.push('_');
        }
        Ok(name)
    }
}

impl<I, A> Selection<'_, I, A> {
    /// An explicit selection can include every root.
    pub fn has_explicit_roots(&self) -> bool {
        self.included.is_some()
    }

    /// Check identity, shape and duplicate bindings before expanding any tree.
    pub fn bind<P>(
        &mut self,
        handle: &Instance<P>,
        contract: Contract,
        install: I,
    ) -> Result<(), TopologyAuthoringError> {
        if !self.application.identity.owns(handle) {
            return Err(ForeignHandle);
        }
        let id = handle.id();
        if self.choices.contains_key(id) {
            return Err(Wiring(format!("duplicate binding for {id}")));
        }
        if self
            .application
            .roots
            .get(id)
            .is_none_or(|root| root.contract != contract)
        {
            return Err(Wiring(format!("incompatible contract for {id}")));
        }
        self.choices.insert(id.clone(), install);
        Ok(())
    }

    /// Select whole trees, including their internal dependencies and children.
    pub fn include_only<'a>(
        &mut self,
        roots: impl IntoIterator<Item = &'a ComponentInstanceId>,
    ) -> Result<(), TopologyAuthoringError> {
        let mut included = BTreeSet::new();
        for id in roots {
            if !self.application.roots.contains_key(id) {
                return Err(Wiring(format!("unknown root {id}")));
            }
            if !included.insert(id.clone()) {
                return Err(Wiring(format!("duplicate root {id}")));
            }
        }
        self.included = Some(included);
        Ok(())
    }

    /// Test membership before materializing any configuration.
    fn includes(&self, id: &ComponentInstanceId) -> bool {
        self.included
            .as_ref()
            .is_none_or(|roots| roots.contains(id))
    }

    /// Partition connections before dropping any excluded roots.
    fn edges(
        &self,
    ) -> impl Iterator<
        Item = Result<
            (&PendingLink, &ComponentInstanceId, &ComponentInstanceId),
            TopologyAuthoringError,
        >,
    > {
        let app = self.application;
        let mut writers = BTreeSet::new();
        app.links.iter().map(move |edge| {
            let (to, ..) = app.directory.get(edge.destination()).ok_or(ForeignHandle)?;
            let (from, ..) = app.directory.get(edge.source()).ok_or(ForeignHandle)?;
            if self.includes(to) {
                if !writers.insert(edge.destination()) {
                    return Err(Wiring(format!(
                        "ambiguous writers for {}",
                        edge.destination()
                    )));
                }
                if !self.includes(from)
                    && !matches!(edge.semantics(), ConnectionSemantics::Logical { .. })
                {
                    return Err(Wiring("cannot replace a physical connection".into()));
                }
            }
            Ok((edge, from, to))
        })
    }

    /// Trace incoming edges backwards through excluded roots. Stop at the first selected publication.
    pub fn boundary(&self) -> Result<Boundary, TopologyAuthoringError> {
        let mut observations = BTreeSet::new();
        let mut edges = Vec::new();
        let mut predecessors = BTreeMap::<_, Vec<_>>::new();
        let mut pending = Vec::new();
        for edge in self.edges() {
            let (link, from, to) = edge?;
            edges.push(RootEdge {
                from: from.clone(),
                to: to.clone(),
                link: link.clone(),
            });
            if !self.includes(to) {
                predecessors
                    .entry(to)
                    .or_default()
                    .push((from, link.source()));
            } else if !self.includes(from) {
                observations.insert(ObservationPoint::Delivery(link.destination().clone()));
                pending.push(from);
            }
        }
        while let Some(root) = pending.pop() {
            // Removing the entry also terminates cycles among excluded roots.
            for (from, source) in predecessors.remove(root).into_iter().flatten() {
                if self.includes(from) {
                    observations.insert(ObservationPoint::Publication(source.clone()));
                } else {
                    pending.push(from);
                }
            }
        }
        let roots: BTreeSet<_> = self
            .application
            .roots
            .keys()
            .filter(|id| self.includes(id))
            .cloned()
            .collect();
        if roots.is_empty() {
            return Err(Wiring("expected at least one boundary root".into()));
        }
        Ok(Boundary {
            roots,
            observations,
            edges,
        })
    }

    /// Instantiate only selected roots. Rebind retained links and replace incoming deliveries.
    pub fn expand<B, E: From<TopologyAuthoringError>>(
        mut self,
        builder: &mut B,
        install: impl Fn(&mut B, I, &str) -> Result<(), E>,
        ports: impl for<'b> Fn(&'b B, &str) -> Result<&'b ComponentPorts, E>,
        mut replace: impl FnMut(&mut B, Incoming<'_, A>) -> Result<(), E>,
    ) -> Result<Vec<PendingLink>, E> {
        let app = self.application;
        for (id, root) in &app.roots {
            if self.includes(id) && !self.choices.contains_key(id) && root.default.is_none() {
                return Err(Wiring(format!("missing binding for {id}")).into());
            }
        }
        for (id, root) in &app.roots {
            if self.includes(id) {
                let choice = self
                    .choices
                    .remove(id)
                    .unwrap_or_else(|| root.default.as_ref().expect("checked default")());
                install(builder, choice, &root.path)?;
            }
        }
        let mut links = Vec::new();
        for edge in self.edges() {
            let (edge, from, to) = edge?;
            if !self.includes(to) {
                continue;
            }
            let (_, input, adapter) = &app.directory[edge.destination()];
            let (_, output, _) = &app.directory[edge.source()];
            let path = &app.roots[to].path;
            if self.includes(from) {
                let source = ports(builder, &app.roots[from].path)?;
                let destination = ports(builder, path)?;
                links.push(
                    source
                        .rebind(output, destination, input, edge)
                        .map_err(TopologyAuthoringError::from)?,
                );
            } else {
                replace(
                    builder,
                    Incoming {
                        destination: edge.destination(),
                        path,
                        input,
                        adapter,
                    },
                )?;
            }
        }
        Ok(links)
    }
}

/// A recorded delivery and the publications that can affect it in the same tag.
pub struct RecordedProvider {
    /// Stable reaction that releases the recorded value.
    pub reaction: ReactionId,
    /// Original destination of the replaced connection.
    pub delivery: PortId,
    /// Retained publications whose possible writers must finish first.
    pub prerequisites: Vec<PortId>,
}

/// Local provider ordering inputs and their image-specific dispatch keys.
#[derive(Default)]
pub struct RecordedProviders {
    /// One provider per substituted delivery.
    pub sources: Vec<RecordedProvider>,
    /// Destination to validate before dispatch. Read only after successful compilation.
    pub deliveries: BTreeMap<boomerang_runtime_types::image::ReactionIndex, PortId>,
}
