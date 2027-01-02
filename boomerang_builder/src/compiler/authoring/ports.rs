//! Project declared ports and install their instance-specific endpoints.
use super::import::port_path;
use super::*;
use crate::authoring::{BankProjection, DeclaredPort, DefinitionOwner};
use std::{any::TypeId, sync::Arc};

/// One instance-specific endpoint in declaration order.
#[derive(Debug)]
struct Endpoint {
    /// Logical identity after installation.
    id: PortId,
    /// Issuing draft and installation attempt.
    declaration: DeclarationId,
    /// Payload identity for imports and typed projections.
    schema: PayloadSchema,
    /// Direction in the public interface.
    direction: PortDirection,
}

impl Endpoint {
    /// Check direction and payload before issuing a typed handle.
    fn check<T: 'static>(&self, direction: PortDirection) -> Result<(), DeclarationError> {
        if self.direction != direction || self.schema.local != TypeId::of::<T>() {
            return Err(DeclarationError::Port(self.id.to_string()));
        }
        Ok(())
    }

    /// Project a verified input.
    fn input<T>(&self) -> TopologyInput<T> {
        TopologyInput {
            id: self.id.clone(),
            declaration: self.declaration,
            payload: PhantomData,
        }
    }

    /// Project a verified output.
    fn output<T>(&self) -> TopologyOutput<T> {
        TopologyOutput {
            id: self.id.clone(),
            declaration: self.declaration,
            payload: PhantomData,
        }
    }
}

/// One field of an interface. A bank member can itself contain several fields.
#[derive(Debug, Default)]
struct PortGroup {
    /// A scalar leaf selects one installed endpoint.
    port: Option<DeclaredPort>,
    /// Local fields sorted by name.
    fields: Vec<(Box<str>, PortGroup)>,
    /// Only bank groups have numeric members.
    members: tinymap::TinyMap<BankPosition, PortGroup>,
}

impl PortGroup {
    /// Select a local field without decoding indexed names.
    fn enter(&mut self, segment: &str) -> &mut Self {
        if segment.is_empty() {
            return self;
        }
        let index = self
            .fields
            .binary_search_by(|(name, _)| name.as_ref().cmp(segment))
            .unwrap_or_else(|i| {
                self.fields.insert(i, (segment.into(), Self::default()));
                i
            });
        &mut self.fields[index].1
    }
}

/// Definition shared by each installation of one public endpoint.
#[derive(Debug)]
struct PortDefinition {
    /// Full name used by explicit imports.
    name: Box<str>,
    /// Structural direction in the reactor interface.
    direction: PortDirection,
    /// Stable payload schema and local Rust type.
    schema: PayloadSchema,
    /// Scalar bank position and width.
    bank: Option<BankMember>,
}

/// Borrow a public field, interface, or bank from one installed component.
#[derive(Clone, Copy)]
pub struct PortView<'a> {
    /// All endpoints for this installation.
    ports: &'a ComponentPorts,
    /// Empty interfaces and zero-width banks have no leaves.
    group: Option<&'a PortGroup>,
    /// Name for diagnostics on missing or incompatible fields.
    name: &'a str,
}

impl<'a> PortView<'a> {
    /// Select one immediate field without constructing a qualified path.
    pub fn field(self, name: &'a str) -> Self {
        let group = self.group.and_then(|group| {
            let i = group
                .fields
                .binary_search_by(|(field, _)| field.as_ref().cmp(name))
                .ok()?;
            Some(&group.fields[i].1)
        });
        Self {
            group,
            name,
            ..self
        }
    }

    /// Visit each bank member once in numeric order.
    pub fn members(self) -> impl ExactSizeIterator<Item = Self> {
        self.group
            .map(|group| group.members.as_view().as_slice())
            .unwrap_or_default()
            .iter()
            .map(move |group| Self {
                group: Some(group),
                ..self
            })
    }

    /// Name of the selected field for shape diagnostics.
    pub fn name(self) -> &'a str {
        self.name
    }

    /// Check direction and payload before projecting a scalar leaf.
    fn endpoint<T: 'static>(
        self,
        direction: PortDirection,
    ) -> Result<&'a Endpoint, DeclarationError> {
        let key = self
            .group
            .and_then(|g| g.port)
            .ok_or_else(|| DeclarationError::Port(self.name.into()))?;
        let endpoint = &self.ports.entries[key];
        endpoint.check::<T>(direction)?;
        Ok(endpoint)
    }

    /// Select an input from this interface.
    pub fn input<T: 'static>(self) -> Result<TopologyInput<T>, DeclarationError> {
        Ok(self.endpoint::<T>(PortDirection::Input)?.input())
    }

    /// Select an output from this interface.
    pub fn output<T: 'static>(self) -> Result<TopologyOutput<T>, DeclarationError> {
        Ok(self.endpoint::<T>(PortDirection::Output)?.output())
    }
}

/// Public names belong to the definition. Only endpoint identities vary by installation.
#[derive(Debug, Default)]
pub(super) struct PortLayout {
    /// Local names in the same order as the installed endpoint table.
    definitions: tinymap::TinyMap<DeclaredPort, PortDefinition>,
    /// Structural projection for the typed facade.
    root: PortGroup,
    /// Input keys in canonical name order.
    inputs: Vec<DeclaredPort>,
    /// Output keys in canonical name order.
    outputs: Vec<DeclaredPort>,
}

impl PortLayout {
    /// Record each public field when the validator creates its descriptor slot.
    pub(super) fn push(
        &mut self,
        name: &str,
        direction: PortDirection,
        schema: PayloadSchema,
        projection: Option<&BankProjection>,
    ) -> Result<(), DeclarationError> {
        let mut group = &mut self.root;
        let mut bank = None;
        let base = projection.map_or(name, |p| p.base.as_ref());
        let mut path = base.split('.').enumerate().peekable();
        while let Some((position, field)) = path.next() {
            group = group.enter(field);
            if let Some(p) = projection.filter(|p| p.segment == position) {
                if group.members.is_empty() {
                    group.members = bank_slots(p.member);
                }
                if group.members.len() != p.member.total() as usize {
                    return Err(DeclarationError::InvalidBank(p.base.to_string()));
                }
                group = &mut group.members[super::position(p.member)];
                // Only direct scalar members carry a bank position in the compiler graph.
                if path.peek().is_none() {
                    bank = Some(p.member);
                }
            }
        }
        let key = self.definitions.insert(PortDefinition {
            name: name.into(),
            direction,
            schema,
            bank,
        });
        group.port = Some(key);
        match direction {
            PortDirection::Input => self.inputs.push(key),
            PortDirection::Output => self.outputs.push(key),
        }
        Ok(())
    }

    /// Sort keys once without changing the declaration order of the port table.
    pub(super) fn finish(mut self) -> Arc<Self> {
        for keys in [&mut self.inputs, &mut self.outputs] {
            keys.sort_unstable_by_key(|&key| &self.definitions[key].name);
        }
        Arc::new(self)
    }

    /// Resolve a name only at a frontend or import boundary.
    fn lookup(
        &self,
        direction: PortDirection,
        name: &str,
    ) -> Result<DeclaredPort, DeclarationError> {
        let keys = match direction {
            PortDirection::Input => &self.inputs,
            PortDirection::Output => &self.outputs,
        };
        keys.binary_search_by(|&key| self.definitions[key].name.as_ref().cmp(name))
            .map(|position| keys[position])
            .map_err(|_| DeclarationError::Port(name.into()))
    }
}

/// Dense instance endpoints with a shared definition for named projections.
#[derive(Debug, Default)]
pub struct ComponentPorts {
    /// Typed definition that owns the public port order.
    owner: Option<DefinitionOwner>,
    /// Each installation preserves the definition's public port order.
    entries: tinymap::TinyMap<DeclaredPort, Endpoint>,
    /// Ordered fields and bank membership shared by all instances.
    layout: Arc<PortLayout>,
}
impl ComponentPorts {
    /// List inputs followed by outputs, each in canonical name order.
    pub fn endpoints(&self) -> impl Iterator<Item = (&str, &PortId, PayloadSchema)> {
        self.layout
            .inputs
            .iter()
            .chain(&self.layout.outputs)
            .map(|&key| {
                let port = &self.entries[key];
                (
                    self.layout.definitions[key].name.as_ref(),
                    &port.id,
                    port.schema,
                )
            })
    }

    /// Bind the same logical edge to two compatible installed interfaces.
    pub fn rebind(
        &self,
        source: &str,
        destination: &Self,
        target: &str,
        edge: &PendingLink,
    ) -> Result<PendingLink, DeclarationError> {
        let from = self.named(PortDirection::Output, source)?;
        let to = destination.named(PortDirection::Input, target)?;
        if &from.id != edge.source() {
            return Err(DeclarationError::Port(source.into()));
        }
        if &to.id != edge.destination() || from.schema != to.schema {
            return Err(DeclarationError::Port(target.into()));
        }
        Ok(PendingLink {
            semantics: edge.semantics(),
            ..PendingLink::connect(&from.output::<()>(), &to.input())
        })
    }

    /// Start structural projection at the root of this installed interface.
    pub fn view(&self) -> PortView<'_> {
        PortView {
            ports: self,
            group: Some(&self.layout.root),
            name: "",
        }
    }

    /// Project a definition key onto this installation.
    fn named(&self, direction: PortDirection, name: &str) -> Result<&Endpoint, DeclarationError> {
        Ok(&self.entries[self.layout.lookup(direction, name)?])
    }

    /// Verify the issuing definition before reading the local key.
    fn declared(
        &self,
        owner: DefinitionOwner,
        key: DeclaredPort,
    ) -> Result<&Endpoint, DeclarationError> {
        if self.owner != Some(owner) {
            return Err(DeclarationError::ForeignPort);
        }
        self.entries.get(key).ok_or(DeclarationError::ForeignPort)
    }

    /// Project an input by its declaration handle.
    pub(crate) fn declared_input<T: 'static>(
        &self,
        owner: DefinitionOwner,
        key: DeclaredPort,
    ) -> Result<TopologyInput<T>, DeclarationError> {
        let port = self.declared(owner, key)?;
        port.check::<T>(PortDirection::Input)?;
        Ok(port.input())
    }

    /// Project an output by its declaration handle.
    pub(crate) fn declared_output<T: 'static>(
        &self,
        owner: DefinitionOwner,
        key: DeclaredPort,
    ) -> Result<TopologyOutput<T>, DeclarationError> {
        let port = self.declared(owner, key)?;
        port.check::<T>(PortDirection::Output)?;
        Ok(port.output())
    }

    /// Retrieve a typed input handle after a local identity check.
    pub fn input<T: 'static>(&self, name: &str) -> Result<TopologyInput<T>, DeclarationError> {
        let port = self.named(PortDirection::Input, name)?;
        port.check::<T>(PortDirection::Input)?;
        Ok(port.input())
    }

    /// Check the port identity, direction and payload after component expansion.
    pub fn supports_observation(&self, point: &ObservationPoint, payload: TypeId) -> bool {
        let direction = match point {
            ObservationPoint::Publication(_) => PortDirection::Output,
            ObservationPoint::Delivery(_) => PortDirection::Input,
        };
        self.entries.values().any(|port| {
            port.direction == direction && &port.id == point.port() && port.schema.local == payload
        })
    }

    /// Retrieve a typed output handle after a local identity check.
    pub fn output<T: 'static>(&self, name: &str) -> Result<TopologyOutput<T>, DeclarationError> {
        let port = self.named(PortDirection::Output, name)?;
        port.check::<T>(PortDirection::Output)?;
        Ok(port.output())
    }
}

impl PortLayout {
    /// Issue endpoints in declaration order for one installation.
    pub(super) fn install(
        self: &Arc<Self>,
        owner: Option<DefinitionOwner>,
        topology: &mut ApplicationTopologyBuilder,
        root: &ReactorId,
        declaration: DeclarationId,
    ) -> Result<ComponentPorts, TopologyAuthoringError> {
        let mut ports = ComponentPorts {
            owner,
            layout: self.clone(),
            entries: tinymap::TinyMap::with_capacity(self.definitions.len()),
        };
        for port in self.definitions.values() {
            let position = u32::try_from(ports.entries.len()).map_err(DeclarationError::from)?;
            let id = PortId::from_path(port_path(root.path(), &port.name)?);
            topology.add_port(
                id.clone(),
                root.clone(),
                port.direction,
                port.bank,
                position,
                None,
            )?;
            topology.bind_port(&id, declaration);
            ports.entries.insert(Endpoint {
                id,
                direction: port.direction,
                schema: port.schema,
                declaration,
            });
        }
        Ok(ports)
    }
}
