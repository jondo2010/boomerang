//! Resolve root implementations and incoming edges before lowering a fresh topology.
//! Installation data and typed port adapters belong to the caller.
use super::*;
use std::{
    any::TypeId,
    collections::{BTreeMap, BTreeSet},
};
use TopologyAuthoringError::{ForeignHandle, Wiring};

/// Substitution requires both an interface identity and an identical ordered port shape.
#[derive(PartialEq, Eq)]
pub struct Contract {
    /// Descriptor name and version for the configuration-free root.
    descriptor: (&'static str, u64),
    /// Only published contracts allow substitution across Rust interface types.
    identity: Identity,
    /// Port names, directions and local and stable payload identities.
    fields: Vec<ReactorField>,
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
        fields: Vec<ReactorField>,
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
pub struct Application<I, A> {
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
    application: Application<I, A>,
}

impl<I, A: Default> Draft<I, A> {
    /// Start one reusable application.
    pub fn new(name: &str) -> Result<Self, TopologyAuthoringError> {
        let topology = TopologyDraft::new(name)?;
        let application = Application {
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
        if path.contains('/') {
            return Err(Wiring("expected a root name".into()));
        }
        let component = ReactorDeclaration {
            contract: contract.descriptor.0.into(),
            implementation: path.into(),
            fields: contract.fields.clone(),
            reactions: vec![],
        }
        .resolve_version(contract.descriptor.1, Default::default(), &[])?;
        let (instance, tree) = self
            .topology
            .component_tree(path, [(path, &component)], project)?;
        let id = instance.id();
        for (name, port, _) in tree[path].ports.endpoints() {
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

    /// Check a typed selector before associating a provider with it.
    pub fn input<T>(&self, port: &TopologyInput<T>) -> Result<&A, TopologyAuthoringError> {
        if !port.belongs_to_draft(&self.topology) {
            return Err(ForeignHandle);
        }
        self.application
            .directory
            .get(port.id())
            .map(|(_, _, data)| data)
            .ok_or(ForeignHandle)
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
    pub fn finish(self) -> Result<Application<I, A>, TopologyAuthoringError> {
        self.topology.finish_configured()?;
        Ok(self.application)
    }
}

/// Per-execution overrides and root inclusion.
pub struct Selection<'a, I, A> {
    /// Shared declaration.
    application: &'a Application<I, A>,
    /// Absent means include every root.
    included: Option<BTreeSet<ComponentInstanceId>>,
    /// One-shot implementation choices.
    choices: BTreeMap<ComponentInstanceId, I>,
}

impl<I, A> Application<I, A> {
    /// Start a selection with every declared default.
    pub fn select(&self) -> Selection<'_, I, A> {
        Selection {
            application: self,
            included: None,
            choices: BTreeMap::new(),
        }
    }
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

impl<I, A> Application<I, A> {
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
        let mut writers = BTreeSet::new();
        for edge in &app.links {
            let (to, input, adapter) =
                app.directory.get(edge.destination()).ok_or(ForeignHandle)?;
            if !self.includes(to) {
                continue;
            }
            if !writers.insert(edge.destination()) {
                return Err(Wiring(format!("ambiguous writers for {}", edge.destination())).into());
            }
            let (from, output, _) = app.directory.get(edge.source()).ok_or(ForeignHandle)?;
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
                if !matches!(edge.semantics(), ConnectionSemantics::Logical { .. }) {
                    return Err(Wiring("cannot replace a physical connection".into()).into());
                }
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
