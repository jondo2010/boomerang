//! Import configured reactor declarations without constructing target state.
use super::*;
use crate::descriptor::{
    ActionSlot, ActionSlotId, ComponentDescriptor, DescriptorBounds, DescriptorBuildError,
    DescriptorLifecycle, DescriptorRelationship, DescriptorRelationshipKind as Kind,
    DescriptorRelationshipTarget as Target, ModeSlot, ModeSlotId, PortSlot, PortSlotId,
    ReactionSlot, ReactionSlotId, ReactorSlot, ReactorSlotId, COMPONENT_DESCRIPTOR_MACRO_ABI,
};
use boomerang_runtime_types::image::{ActionIndex, DeadlineMiss, PortIndex};
use std::{any::TypeId, collections::BTreeSet, sync::Arc};

/// A stable cross-target payload key and its process-local Rust identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PayloadSchema {
    /// Only this key contributes to the descriptor fingerprint.
    pub key: &'static str,
    /// Used for typed topology handles within this compilation.
    pub local: TypeId,
}

/// A configured reactor interface or private resource.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ReactorField {
    /// Start deadline in nanoseconds.
    Deadline(String, u64),
    /// Private mode group and initial mode name.
    Modes(String, String),
    /// Required direct child, including children without ports.
    Child(String),
    /// Direct child and its parent-owned activation mode.
    ScopedChild(String, String),
    /// A public input of a direct child, writable from the parent.
    ChildInput(String, PayloadSchema),
    /// A public output of a direct child, readable from the parent.
    ChildOutput(String, PayloadSchema),
    /// Public input.
    Input(String, PayloadSchema),
    /// Public output.
    Output(String, PayloadSchema),
    /// Logical action, minimum delay in nanoseconds, optional owning mode and payload schema.
    Logical(String, u64, Option<String>, PayloadSchema),
    /// Native input with minimum delay, mode and payload schema.
    Physical(String, u64, Option<String>, PayloadSchema),
    /// Private one-shot timer with a nanosecond offset.
    Timer(String, u64),
    /// Timer name, offset and positive period in nanoseconds.
    Periodic(String, u64, u64),
    /// Timer name, offset, optional period and owning mode.
    ScopedTimer(String, u64, Option<u64>, String),
}

impl ReactorField {
    /// Payload contract for an action or port.
    pub fn schema(&self) -> Option<PayloadSchema> {
        match self {
            Self::Logical(_, _, _, s)
            | Self::Physical(_, _, _, s)
            | Self::Input(_, s)
            | Self::Output(_, s)
            | Self::ChildInput(_, s)
            | Self::ChildOutput(_, s) => Some(*s),
            _ => None,
        }
    }
    /// Return the resource name used for field lookup.
    fn name(&self) -> &str {
        match self {
            Self::Deadline(name, _)
            | Self::Modes(name, _)
            | Self::ScopedChild(name, _)
            | Self::Child(name)
            | Self::ChildInput(name, _)
            | Self::ChildOutput(name, _)
            | Self::Input(name, _)
            | Self::Output(name, _)
            | Self::Logical(name, ..)
            | Self::Physical(name, ..)
            | Self::ScopedTimer(name, ..)
            | Self::Timer(name, _)
            | Self::Periodic(name, ..) => name,
        }
    }
}

/// Activation source independent of callback arguments.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ReactionTrigger {
    /// Reactor startup.
    Startup,
    /// Entry into the owning mode through reset.
    Reset,
    /// Reactor shutdown.
    Shutdown,
    /// Named local input or timer.
    Field(String),
}

/// Arguments in invocation order. Context capabilities occupy no port slots.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ReactionArgument {
    /// One parameter spanning the next contiguous port arguments.
    Aggregate(String, u32),
    /// Named transition authority.
    Transition(String, ModeTransitionKind),
    /// Borrow a local input.
    Read(String),
    /// Borrow a possibly absent local input.
    OptionalRead(String),
    /// Schedule a unit logical action.
    Schedule(String),
    /// Current-tag action or timer presence.
    Presence(String),
    /// Current logical tag.
    Tag,
    /// Graceful shutdown authority.
    Stop,
    /// Publish to a local output.
    Write(String),
}

impl ReactionArgument {
    /// Return the field name for an argument that binds one resource.
    pub(crate) fn name(&self) -> Option<&str> {
        match self {
            Self::Read(name)
            | Self::OptionalRead(name)
            | Self::Schedule(name)
            | Self::Presence(name)
            | Self::Write(name) => Some(name),
            Self::Aggregate(..) | Self::Transition(..) | Self::Tag | Self::Stop => None,
        }
    }
}

/// A resolved method signature with explicit resource names.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReactionDeclaration {
    /// Relative start deadline in nanoseconds and selected response.
    pub deadline: Option<(u64, DeadlineMiss<String>)>,
    /// External operation contract, or None for an ordinary reaction.
    pub external_effect: Option<boomerang_runtime_types::image::EffectContract>,
    /// Optional reactor-local mode scope.
    pub mode: Option<String>,
    /// Exclusive state access requested by the receiver.
    pub mutable: bool,
    /// Stable method name.
    pub name: String,
    /// Independent activation sources.
    pub triggers: Vec<ReactionTrigger>,
    /// Positional parameters, including non-port capabilities.
    pub arguments: Vec<ReactionArgument>,
    /// Lower values execute first among eligible methods of this reactor.
    pub priority: u32,
}

/// Configured reactor fields and reactions for contract version one.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReactorDeclaration {
    /// Public interface identity.
    pub contract: String,
    /// Implementation identity and descriptor root.
    pub implementation: String,
    /// Fields in declaration order.
    pub fields: Vec<ReactorField>,
    /// Methods in declaration order.
    pub reactions: Vec<ReactionDeclaration>,
}

/// A reactor declaration or port binding failed validation.
#[derive(Debug, thiserror::Error)]
pub enum DeclarationError {
    /// Two instances claim one implementation with incompatible exports.
    #[error("incompatible configurations for {0}")]
    Incompatible(ImplementationId),
    /// Invalid flat mode declaration.
    #[error("invalid modes: {0}")]
    Modes(&'static str),
    /// Missing, extra or incompatible compiled slot.
    #[error("reaction `{0}` has an incompatible callback layout at argument {1}")]
    Layout(String, usize),
    /// The port has a different direction or payload, or is absent.
    #[error("missing or incompatible port `{0}`")]
    Port(String),
    /// Invalid stable identity.
    #[error(transparent)]
    Identity(#[from] InvalidStableId),
    /// Inconsistent descriptor.
    #[error(transparent)]
    Descriptor(#[from] DescriptorBuildError),
    /// Invalid or conflicting field.
    #[error("duplicate or reserved field `{0}`")]
    DuplicateField(String),
    /// Missing physical action or incompatible initializer payload.
    #[error("invalid physical sender for action `{0}`")]
    InvalidSender(String),
    /// Invalid child resource path.
    #[error("invalid child resource {0}")]
    InvalidChild(String),
    /// Timer outside the compiler's nanosecond range.
    #[error("timer `{0}` exceeds the signed nanosecond range")]
    TimerRange(String),
    /// Missing activation.
    #[error("reaction `{0}` has no trigger")]
    MissingTrigger(String),
    /// Unknown, incompatible or conflicting target.
    #[error("reaction `{reaction}` has invalid {role} for `{field}`")]
    Access {
        /// Offending method.
        reaction: String,
        /// Requested role.
        role: &'static str,
        /// Referenced field.
        field: String,
    },
    /// Source order exceeds the compiler's position range.
    #[error("reactor declaration exceeds u32 positions")]
    PositionOverflow(#[from] std::num::TryFromIntError),
}

/// Validated component. Reuse this value for multiple logical instances.
#[derive(Clone, Debug)]
pub struct ConfiguredComponent {
    /// Configured fields and callback signatures shared by instances.
    declaration: Arc<ReactorDeclaration>,
    /// Validated slot and relationship metadata for this component.
    descriptor: ComponentDescriptor,
}

/// Split a trailing numeric index from its bank name.
fn lane(name: &str) -> Option<(&str, u32)> {
    let (base, index) = name.strip_suffix(']')?.rsplit_once('[')?;
    Some((base, index.parse().ok()?))
}

/// Append a port name and any bank index as separate path segments.
pub(super) fn port_path(root: &StablePath, name: &str) -> Result<StablePath, InvalidStableId> {
    match lane(name) {
        Some((base, i)) => Ok(root.append_name(base)?.append_bank_index(i)),
        None => root.append_name(name),
    }
}

impl ReactorDeclaration {
    /// Resolve a slash-separated authored path with numeric child indices.
    pub fn instance_id(path: &str) -> Result<ComponentInstanceId, InvalidStableId> {
        let mut parts = path.split('/');
        let mut root = StablePath::from_name(parts.next().unwrap_or_default())?;
        for name in parts {
            root = port_path(&root, name)?;
        }
        Ok(ComponentInstanceId::from_path(root))
    }
    /// Identify an authored port before the selected implementation declares its payload.
    pub fn port_id(path: &str, name: &str) -> Result<PortId, InvalidStableId> {
        let instance = Self::instance_id(path)?;
        Ok(PortId::from_path(port_path(instance.path(), name)?))
    }

    /// Derive bank membership from the index and the number of matching fields.
    pub(super) fn bank(&self, name: &str) -> Result<Option<BankMember>, DeclarationError> {
        let Some((base, index)) = lane(name) else {
            return Ok(None);
        };
        let width = self
            .fields
            .iter()
            .filter(|f| lane(f.name()).is_some_and(|(b, _)| b == base))
            .count();
        BankMember::new(index, width.try_into()?)
            .map(Some)
            .map_err(|_| DeclarationError::Port(name.into()))
    }

    // A replacement can change private state and its descriptor root. The configured
    // fields and ordered callback contracts still belong to the frozen instance.
    /// Check that a replacement preserves the contract, configured fields and ordered reactions.
    pub(in crate::compiler) fn same_projection(&self, selected: &Self) -> bool {
        self.contract == selected.contract
            && self.fields == selected.fields
            && self.reactions == selected.reactions
    }

    /// Offsets are supplied by each configured instance. All other fields must agree.
    pub(in crate::compiler) fn compatible(&self, other: &Self) -> bool {
        self.contract == other.contract
            && self.implementation == other.implementation
            && self.reactions == other.reactions
            && self.fields.len() == other.fields.len()
            && self
                .fields
                .iter()
                .zip(&other.fields)
                .all(|(a, b)| match (a, b) {
                    (
                        ReactorField::ScopedTimer(x, _, p, m),
                        ReactorField::ScopedTimer(y, _, q, n),
                    ) => x == y && p == q && m == n,
                    (ReactorField::Timer(x, _), ReactorField::Timer(y, _)) => x == y,
                    (ReactorField::Periodic(x, _, p), ReactorField::Periodic(y, _, q)) => {
                        x == y && p == q
                    }
                    _ => a == b,
                })
    }
}

impl ConfiguredComponent {
    /// Register invariant implementation metadata once and bind this exact configuration.
    pub fn register(
        &self,
        instance: ComponentInstanceId,
        catalog: &mut ImplementationCatalog,
    ) -> Result<ImplementationBinding, DeclarationError> {
        self.register_addition(instance, &ImplementationCatalog::new(), catalog)
    }

    /// Reuse committed descriptors. Keep new descriptors private until the entire tree succeeds.
    pub(super) fn register_addition(
        &self,
        instance: ComponentInstanceId,
        committed: &ImplementationCatalog,
        additions: &mut ImplementationCatalog,
    ) -> Result<ImplementationBinding, DeclarationError> {
        let id = ImplementationId::new(self.declaration.implementation.as_str())?;
        let descriptor = committed.get(&id).unwrap_or_else(|| {
            additions
                .entry(id.clone())
                .or_insert_with(|| self.descriptor.clone())
        });
        if descriptor.bounds() != self.descriptor.bounds()
            || descriptor.reactor_slots() != self.descriptor.reactor_slots()
            || !descriptor
                .declaration
                .as_ref()
                .is_some_and(|decl| decl.compatible(&self.declaration))
        {
            return Err(DeclarationError::Incompatible(id));
        }
        let mut binding = ImplementationBinding::new(instance, id);
        binding.configured = Some((self.declaration.clone(), self.descriptor.bounds()));
        Ok(binding)
    }

    /// Inspect the ordered projection used to construct the descriptor.
    pub fn declaration(&self) -> &ReactorDeclaration {
        &self.declaration
    }

    /// Export metadata for the implementation catalog.
    pub fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
}

/// Typed instance handles indexed by public field name.
#[derive(Debug, Default)]
pub struct ComponentPorts {
    /// Payload schemas and erased handles for public inputs.
    inputs: BTreeMap<String, (PayloadSchema, TopologyInput<()>)>,
    /// Payload schemas and erased handles for public outputs.
    outputs: BTreeMap<String, (PayloadSchema, TopologyOutput<()>)>,
}
impl ComponentPorts {
    /// List the local names, identities and payloads of all public ports.
    pub fn endpoints(&self) -> impl Iterator<Item = (&str, &PortId, PayloadSchema)> {
        self.inputs
            .iter()
            .map(|(name, (schema, port))| (name.as_str(), port.id(), *schema))
            .chain(
                self.outputs
                    .iter()
                    .map(|(name, (schema, port))| (name.as_str(), port.id(), *schema)),
            )
    }

    /// Bind the same logical edge to two compatible installed interfaces.
    pub fn rebind(
        &self,
        source: &str,
        destination: &Self,
        target: &str,
        edge: &PendingLink,
    ) -> Result<PendingLink, DeclarationError> {
        let (a, from) = self
            .outputs
            .get(source)
            .filter(|(_, p)| p.id() == edge.source())
            .ok_or_else(|| DeclarationError::Port(source.into()))?;
        let (b, to) = destination
            .inputs
            .get(target)
            .filter(|(_, p)| p.id() == edge.destination())
            .ok_or_else(|| DeclarationError::Port(target.into()))?;
        if a != b {
            return Err(DeclarationError::Port(target.into()));
        }
        Ok(PendingLink {
            semantics: edge.semantics(),
            ..PendingLink::connect(from, to)
        })
    }

    /// Count each indexed member once, including groups with several ports.
    pub fn width(&self, name: &str) -> usize {
        let prefix = format!("{name}[");
        self.inputs
            .keys()
            .chain(self.outputs.keys())
            .filter_map(|path| path.strip_prefix(&prefix)?.split_once(']').map(|(i, _)| i))
            .collect::<BTreeSet<_>>()
            .len()
    }
    /// Retrieve a typed input handle after a local identity check.
    pub fn input<T: 'static>(&self, name: &str) -> Result<TopologyInput<T>, DeclarationError> {
        let (_, port) = self
            .inputs
            .get(name)
            .filter(|(schema, _)| schema.local == TypeId::of::<T>())
            .ok_or_else(|| DeclarationError::Port(name.into()))?;
        Ok(TopologyInput {
            id: port.id.clone(),
            declaration: port.declaration,
            payload: PhantomData,
        })
    }

    /// Check the port identity, direction and payload after component expansion.
    pub fn supports_observation(&self, point: &ObservationPoint, payload: TypeId) -> bool {
        match point {
            ObservationPoint::Publication(id) => self
                .outputs
                .values()
                .any(|(schema, port)| port.id() == id && schema.local == payload),
            ObservationPoint::Delivery(id) => self
                .inputs
                .values()
                .any(|(schema, port)| port.id() == id && schema.local == payload),
        }
    }

    /// Retrieve a typed output handle after a local identity check.
    pub fn output<T: 'static>(&self, name: &str) -> Result<TopologyOutput<T>, DeclarationError> {
        let (_, port) = self
            .outputs
            .get(name)
            .filter(|(schema, _)| schema.local == TypeId::of::<T>())
            .ok_or_else(|| DeclarationError::Port(name.into()))?;
        Ok(TopologyOutput {
            id: port.id.clone(),
            declaration: port.declaration,
            payload: PhantomData,
        })
    }
}

impl ReactorDeclaration {
    /// A resource group and a public port group can both contain dots.
    /// Resolve the boundary using the declared children.
    fn child_port<'a>(&'a self, path: &'a str) -> Option<(&'a str, &'a str)> {
        let mut matches = self.fields.iter().filter_map(|field| {
            let (ReactorField::Child(name) | ReactorField::ScopedChild(name, _)) = field else {
                return None;
            };
            let port = path.strip_prefix(name.as_str())?.strip_prefix('.')?;
            Some((name.as_str(), port))
        });
        let pair = matches.next()?;
        matches.next().is_none().then_some(pair)
    }

    /// Resolve the structural path of a configured field or indexed port.
    pub fn field_path(&self, root: &StablePath, name: &str) -> Result<StablePath, InvalidStableId> {
        if self.fields.iter().any(
            |f| matches!(f,ReactorField::ChildInput(n, _)|ReactorField::ChildOutput(n, _) if n==name),
        ) {
            let (child, port) = self.child_port(name).ok_or_else(|| InvalidStableId::new(name, "expected one declared child for port"))?;
            return port_path(&port_path(root, child)?, port);
        }
        port_path(root, name)
    }
    /// Validate metadata without claiming any storage bounds.
    pub fn resolve(self) -> Result<ConfiguredComponent, DeclarationError> {
        self.resolve_with_bounds(DescriptorBounds::default())
    }

    /// Validate the declaration with the deployment's storage budgets.
    pub fn resolve_with_bounds(
        self,
        bounds: DescriptorBounds,
    ) -> Result<ConfiguredComponent, DeclarationError> {
        self.resolve_with_senders(bounds, &[])
    }

    /// Validate the configured physical sender parameters and record their descriptor slots.
    pub fn resolve_with_senders(
        self,
        bounds: DescriptorBounds,
        senders: &[(&str, TypeId)],
    ) -> Result<ConfiguredComponent, DeclarationError> {
        self.resolve_version(1, bounds, senders)
    }

    /// Resolve the public contract version selected for this implementation.
    pub fn resolve_version(
        self,
        version: u64,
        bounds: DescriptorBounds,
        senders: &[(&str, TypeId)],
    ) -> Result<ConfiguredComponent, DeclarationError> {
        ImplementationId::new(self.implementation.as_str())?;
        let root = StablePath::from_name(self.implementation.as_str())?;
        let reactor = ReactorSlotId::from_path(root.clone());
        let mut ports = Vec::new();
        let mut actions = Vec::new();
        let mut fields = BTreeMap::new();
        u32::try_from(self.fields.len() + 2)?;
        for field in &self.fields {
            let name = field.name();
            if matches!(name, "startup" | "shutdown" | "__startup" | "__shutdown")
                || fields.insert(name, field).is_some()
            {
                return Err(DeclarationError::DuplicateField(name.into()));
            }
            match field {
                ReactorField::ChildInput(_, _) | ReactorField::ChildOutput(_, _) => {
                    let valid = self
                        .child_port(name)
                        .is_some_and(|(_, port)| port.split('.').all(|part| !part.is_empty()));
                    if !valid {
                        return Err(DeclarationError::InvalidChild(name.into()));
                    }
                    continue;
                }
                ReactorField::Child(_) | ReactorField::ScopedChild(..)
                    if name.split('.').any(str::is_empty) =>
                {
                    return Err(DeclarationError::InvalidChild(name.into()));
                }
                ReactorField::Deadline(..)
                | ReactorField::Modes(..)
                | ReactorField::ScopedChild(..)
                | ReactorField::Child(_) => {
                    root.append_name(name)?;
                    continue;
                }
                _ => {}
            }
            let path = root.append_name(name)?;
            match field {
                ReactorField::Logical(_, nanos, _, _)
                | ReactorField::Physical(_, nanos, _, _)
                | ReactorField::ScopedTimer(_, nanos, ..)
                | ReactorField::Timer(_, nanos)
                | ReactorField::Periodic(_, nanos, _) => {
                    if let ReactorField::Periodic(_, _, period)
                    | ReactorField::ScopedTimer(_, _, Some(period), _) = field
                    {
                        if *period == 0 || i64::try_from(*period).is_err() {
                            return Err(DeclarationError::TimerRange(name.into()));
                        }
                    }
                    i64::try_from(*nanos).map_err(|_| DeclarationError::TimerRange(name.into()))?;
                    actions.push(ActionSlot {
                        id: ActionSlotId::from_path(path),
                        reactor: reactor.clone(),
                    });
                }
                _ => ports.push(PortSlot {
                    id: PortSlotId::from_path(port_path(&root, name)?),
                    reactor: reactor.clone(),
                    direction: if matches!(field, ReactorField::Input(_, _)) {
                        PortDirection::Input
                    } else {
                        PortDirection::Output
                    },
                }),
            }
        }
        let mut initial = None;
        for field in &self.fields {
            if let ReactorField::Modes(_, name) = field {
                if initial.replace(name.as_str()).is_some() {
                    return Err(DeclarationError::Modes("multiple mode groups"));
                }
            }
        }
        let mut names = BTreeSet::from_iter(initial);
        for field in &self.fields {
            if let ReactorField::ScopedTimer(_, _, _, mode)
            | ReactorField::ScopedChild(_, mode)
            | ReactorField::Logical(_, _, Some(mode), _)
            | ReactorField::Physical(_, _, Some(mode), _) = field
            {
                names.insert(mode.as_str());
            }
        }
        let mut reactions = Vec::new();
        let mut relationships = Vec::new();
        let mut inherited = BTreeMap::new();
        for body in &self.reactions {
            if let Some((_, DeadlineMiss::Handler(name))) = &body.deadline {
                let valid = self.reactions.iter().any(|h| {
                    h.name == *name
                        && h.deadline.is_none()
                        && h.triggers.is_empty()
                        && h.mode == body.mode
                });
                if !valid || inherited.insert(name, &body.triggers).is_some() {
                    return Err(DeclarationError::Access {
                        reaction: body.name.clone(),
                        role: "deadline handler",
                        field: name.clone(),
                    });
                }
            }
        }
        for method in &self.reactions {
            let id = ReactionSlotId::from_path(root.append_name(method.name.as_str())?);
            method.resolve(
                &fields,
                &root,
                &id,
                &mut relationships,
                inherited.get(&method.name).map(|v| v.as_slice()),
            )?;
            let mut add = |name: &str, kind, mode_transition| -> Result<(), DeclarationError> {
                relationships.push(DescriptorRelationship {
                    reaction: id.clone(),
                    kind,
                    target: Target::Mode(ModeSlotId::from_path(root.append_name(name)?)),
                    mode_transition,
                    declaration_position: 0,
                });
                Ok(())
            };
            if let Some(scope) = &method.mode {
                names.insert(scope);
                add(scope, Kind::Scope, None)?;
            }
            let mut transitions = method.transitions();
            if let Some((target, kind)) = transitions.next() {
                if transitions.next().is_some() {
                    return Err(DeclarationError::Modes(
                        "multiple transitions in one reaction",
                    ));
                }
                names.insert(target);
                add(target, Kind::Mode, Some(kind))?;
            }
            reactions.push(ReactionSlot {
                id,
                reactor: reactor.clone(),
                declaration_position: reactions.len().try_into()?,
                external_effect: method.external_effect,
            });
        }
        if initial.is_none() && !names.is_empty() {
            return Err(DeclarationError::Modes("missing mode group"));
        }
        let mut modes = Vec::new();
        for name in names {
            modes.push(ModeSlot {
                id: ModeSlotId::from_path(root.append_name(name)?),
                reactor: reactor.clone(),
                parent: None,
                initial: Some(name) == initial,
            });
        }
        let mut slots = Vec::with_capacity(senders.len());
        for &(path, payload) in senders {
            if !matches!(fields.get(path), Some(ReactorField::Physical(_, _, _, schema)) if schema.local == payload)
            {
                return Err(DeclarationError::InvalidSender(path.into()));
            }
            slots.push(ActionSlotId::from_path(root.append_name(path)?));
        }
        let mut descriptor = ComponentDescriptor::try_new(
            ContractId::new(self.contract.as_str())?,
            version,
            COMPONENT_DESCRIPTOR_MACRO_ABI,
            vec![ReactorSlot {
                id: reactor,
                parent: None,
                capabilities: (!slots.is_empty()).then_some(crate::InitializerCapabilities {
                    actions: slots,
                    source: None,
                    output_observer: false,
                    clock_control: false,
                }),
            }],
            ports,
            actions,
            reactions,
            modes,
            vec![],
            vec![],
            relationships,
            vec![],
            vec![],
            bounds,
        )?;
        let declaration = Arc::new(self);
        descriptor.declaration = Some(declaration.clone());
        Ok(ConfiguredComponent {
            declaration,
            descriptor,
        })
    }
}

/// One method parameter paired with its compiled scheduler destination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArgumentBinding<'a> {
    /// Borrow the current action payload with its presence requirement.
    ActionRead(&'a str, ActionIndex, bool),
    /// A port bank in declaration order. Each entry retains its logical member path.
    Bank {
        /// Path of the entire collection.
        path: &'a str,
        /// True when the reaction can publish to these ports.
        write: bool,
        /// Individual port bindings in lane order.
        members: Vec<(&'a str, PortIndex)>,
    },
    /// Transition target and policy from the reaction declaration.
    Transition(&'a str, ModeTransitionKind),
    /// Path, port and presence requirement.
    Read(&'a str, PortIndex, bool),
    /// Output publication.
    Write(&'a str, PortIndex),
    /// Unit action scheduling.
    Schedule(&'a str, ActionIndex),
    /// Action or timer presence.
    Presence(&'a str, ActionIndex),
    /// Current tag without a scheduler slot.
    Tag,
    /// Shutdown authority without a scheduler slot.
    Stop,
}

impl ReactionDeclaration {
    /// Iterate over the requested mode changes and their transition kinds.
    fn transitions(&self) -> impl Iterator<Item = (&str, ModeTransitionKind)> {
        self.arguments.iter().filter_map(|arg| match arg {
            ReactionArgument::Transition(name, kind) => Some((name.as_str(), *kind)),
            _ => None,
        })
    }
    /// Check the ordered callback layout before either driver creates executable bindings.
    pub fn bind_arguments(
        &self,
        slots: &[CallbackArgument],
    ) -> Result<Vec<ArgumentBinding<'_>>, DeclarationError> {
        use ArgumentBinding as Bound;
        use ReactionArgument as Arg;
        let mut slots = slots.iter().copied();
        let mut result = Vec::with_capacity(self.arguments.len());
        let mut arguments = self.arguments.iter();
        while let Some(arg) = arguments.next() {
            let invalid = || DeclarationError::Layout(self.name.clone(), result.len());
            let binding = match arg {
                Arg::Transition(name, kind) => Bound::Transition(name, *kind),
                Arg::Aggregate(path, width) => {
                    // The descriptor expands a bank into scheduler slots. Both dispatchers
                    // need one argument with its complete member list, including absent inputs.
                    let mut members = Vec::new();
                    let write = matches!(arguments.as_slice().first(), Some(Arg::Write(_)));
                    for _ in 0..*width {
                        members.push(match (write, arguments.next(), slots.next()) {
                            (
                                true,
                                Some(Arg::Write(name)),
                                Some(CallbackArgument::Output(port)),
                            )
                            | (
                                false,
                                Some(Arg::OptionalRead(name)),
                                Some(CallbackArgument::Input(port)),
                            ) => (name.as_str(), port),
                            _ => return Err(invalid()),
                        });
                    }
                    Bound::Bank {
                        path,
                        write,
                        members,
                    }
                }
                Arg::Tag => Bound::Tag,
                Arg::Stop => Bound::Stop,
                _ => match (arg, slots.next()) {
                    (
                        Arg::Read(path) | Arg::OptionalRead(path),
                        Some(CallbackArgument::Input(port)),
                    ) => Bound::Read(path, port, matches!(arg, Arg::Read(_))),
                    (Arg::Write(path), Some(CallbackArgument::Output(port))) => {
                        Bound::Write(path, port)
                    }
                    (
                        Arg::Read(path) | Arg::OptionalRead(path),
                        Some(CallbackArgument::Action(key)),
                    ) => Bound::ActionRead(path, key, matches!(arg, Arg::Read(_))),
                    (Arg::Schedule(path), Some(CallbackArgument::Action(action))) => {
                        Bound::Schedule(path, action)
                    }
                    (Arg::Presence(path), Some(CallbackArgument::Presence(action))) => {
                        Bound::Presence(path, action)
                    }
                    _ => return Err(invalid()),
                },
            };
            result.push(binding);
        }
        if slots.next().is_some() {
            return Err(DeclarationError::Layout(self.name.clone(), result.len()));
        }
        Ok(result)
    }

    /// Validate reaction access and record relationships to descriptor slots.
    fn resolve(
        &self,
        fields: &BTreeMap<&str, &ReactorField>,
        root: &StablePath,
        id: &ReactionSlotId,
        relationships: &mut Vec<DescriptorRelationship>,
        inherited: Option<&[ReactionTrigger]>,
    ) -> Result<(), DeclarationError> {
        if self.triggers.is_empty() && inherited.is_none() {
            return Err(DeclarationError::MissingTrigger(self.name.clone()));
        }
        let invalid = |role, name: &str| DeclarationError::Access {
            reaction: self.name.clone(),
            role,
            field: name.into(),
        };
        let mut record = |kind, target, declaration_position| {
            relationships.push(DescriptorRelationship {
                reaction: id.clone(),
                kind,
                target,
                declaration_position,
                mode_transition: None,
            });
        };
        let mut triggers = BTreeSet::new();
        for (position, trigger) in inherited.unwrap_or(&self.triggers).iter().enumerate() {
            let (name, target) = match trigger {
                ReactionTrigger::Reset if self.mode.is_some() => {
                    ("__reset", Target::Lifecycle(DescriptorLifecycle::Reset))
                }
                ReactionTrigger::Reset => return Err(invalid("unscoped reset", "reset")),
                ReactionTrigger::Startup => {
                    ("__startup", Target::Lifecycle(DescriptorLifecycle::Startup))
                }
                ReactionTrigger::Shutdown => (
                    "__shutdown",
                    Target::Lifecycle(DescriptorLifecycle::Shutdown),
                ),
                ReactionTrigger::Field(name) => {
                    let target = match fields.get(name.as_str()) {
                        Some(ReactorField::ChildOutput(_, _)) => {
                            Target::Lexical(StablePath::from_name(name.as_str())?)
                        }
                        Some(ReactorField::Input(_, _)) => {
                            Target::Port(PortSlotId::from_path(port_path(root, name)?))
                        }
                        Some(
                            ReactorField::Logical(..)
                            | ReactorField::Physical(..)
                            | ReactorField::ScopedTimer(..)
                            | ReactorField::Timer(..)
                            | ReactorField::Periodic(..),
                        ) => Target::Action(ActionSlotId::from_path(
                            root.append_name(name.as_str())?,
                        )),
                        _ => return Err(invalid("trigger", name)),
                    };
                    (name.as_str(), target)
                }
            };
            if !triggers.insert(name) {
                return Err(invalid("duplicate trigger", name));
            }
            if inherited.is_none() {
                record(Kind::Trigger, target, position.try_into()?);
            }
        }
        let mut reads = BTreeSet::new();
        let mut writes = BTreeSet::new();
        for (i, argument) in self.arguments.iter().enumerate() {
            if let ReactionArgument::Aggregate(base, width) = argument {
                let mut write = None;
                let mut payload = None;
                let mut projected = fields
                    .keys()
                    .filter_map(|name| {
                        let (prefix, rest) = name.split_once('[')?;
                        let (index, suffix) = rest.split_once(']')?;
                        (base.strip_prefix(prefix) == Some(suffix)).then_some((index, *name))
                    })
                    .collect::<Vec<_>>();
                projected.sort_by_key(|(i, _)| i.parse::<u32>().ok());
                if projected.len() != *width as usize {
                    return Err(invalid("aggregate width", base));
                }
                if *width == 0 {
                    return Err(invalid("empty aggregate", base));
                }
                for j in 0..*width {
                    let Some(
                        member @ (ReactionArgument::OptionalRead(_) | ReactionArgument::Write(_)),
                    ) = self.arguments.get(i + 1 + j as usize)
                    else {
                        return Err(invalid("missing lane", base));
                    };
                    let output = matches!(member, ReactionArgument::Write(_));
                    let (index, path) = projected[j as usize];
                    let schema = fields[path].schema();
                    if *write.get_or_insert(output) != output
                        || *payload.get_or_insert(schema) != schema
                        || index != j.to_string()
                        || member.name() != Some(path)
                    {
                        return Err(invalid("lane", base));
                    }
                }
            }
            let Some(name) = argument.name() else {
                continue;
            };
            if matches!(argument, ReactionArgument::Read(_))
                && (triggers.len() != 1 || !triggers.contains(name))
            {
                return Err(invalid("required input without guaranteed presence", name));
            }
            let (kind, seen) = match (argument, fields.get(name)) {
                (
                    ReactionArgument::Presence(_),
                    Some(
                        ReactorField::Logical(..)
                        | ReactorField::Physical(..)
                        | ReactorField::ScopedTimer(..)
                        | ReactorField::Timer(..)
                        | ReactorField::Periodic(..),
                    ),
                ) => (Kind::Use, &mut reads),
                (
                    ReactionArgument::Schedule(_),
                    Some(ReactorField::Logical(..) | ReactorField::Physical(..)),
                ) => (Kind::Effect, &mut writes),
                (ReactionArgument::Schedule(_), _) => return Err(invalid("schedule", name)),
                (ReactionArgument::Presence(_), _) => return Err(invalid("timer presence", name)),
                (
                    ReactionArgument::Read(_) | ReactionArgument::OptionalRead(_),
                    Some(
                        ReactorField::Logical(..)
                        | ReactorField::Physical(..)
                        | ReactorField::Input(_, _)
                        | ReactorField::ChildOutput(_, _),
                    ),
                ) => (Kind::Use, &mut reads),
                (
                    ReactionArgument::Write(_),
                    Some(ReactorField::Output(_, _) | ReactorField::ChildInput(_, _)),
                ) => (Kind::Effect, &mut writes),
                (
                    ReactionArgument::Aggregate(..)
                    | ReactionArgument::Transition(..)
                    | ReactionArgument::Tag
                    | ReactionArgument::Stop,
                    _,
                ) => continue,
                (ReactionArgument::Read(_) | ReactionArgument::OptionalRead(_), _) => {
                    return Err(invalid("read", name));
                }
                (ReactionArgument::Write(_), _) => return Err(invalid("write", name)),
            };
            if !seen.insert(name) {
                if kind == Kind::Effect {
                    return Err(invalid("duplicate write", name));
                }
                continue;
            }
            record(
                kind,
                if matches!(
                    argument,
                    ReactionArgument::Presence(_) | ReactionArgument::Schedule(_)
                ) || matches!(
                    fields.get(name),
                    Some(ReactorField::Logical(..) | ReactorField::Physical(..))
                ) {
                    Target::Action(ActionSlotId::from_path(root.append_name(name)?))
                } else if matches!(
                    fields.get(name),
                    Some(ReactorField::ChildInput(_, _) | ReactorField::ChildOutput(_, _))
                ) {
                    Target::Lexical(StablePath::from_name(name)?)
                } else {
                    Target::Port(PortSlotId::from_path(port_path(root, name)?))
                },
                (seen.len() - 1).try_into()?,
            );
        }
        Ok(())
    }
}

impl ComponentDefinition for &ConfiguredComponent {
    type Ports = ComponentPorts;

    fn contract(&self) -> (&str, u64) {
        (
            &self.declaration.contract,
            self.descriptor.contract_version(),
        )
    }

    fn declare(
        &self,
        topology: &mut ComponentTopology<'_>,
    ) -> Result<ComponentPorts, TopologyAuthoringError> {
        let root = topology.root().clone();
        topology.builder().set_reactor_declaration(
            &ComponentInstanceId::from_path(root.path().clone()),
            self.declaration.clone(),
        );
        let mode_id = |name: &str| root.path().append_name(name).map(ModeId::from_path);
        for slot in self.descriptor.mode_slots() {
            let Some(StablePathSegment::Name(name)) = slot.id.path().segments().last() else {
                unreachable!("reactor modes have named slots")
            };
            topology
                .builder()
                .add_mode(mode_id(name)?, root.clone(), None, slot.initial)?;
        }
        let mut ports = ComponentPorts::default();
        let mut actions = BTreeSet::from(["__startup", "__shutdown"]);
        for field in &self.declaration.fields {
            let position = (ports.inputs.len() + ports.outputs.len()) as u32;
            match field {
                ReactorField::Deadline(..)
                | ReactorField::Modes(..)
                | ReactorField::ScopedChild(..)
                | ReactorField::Child(_)
                | ReactorField::ChildInput(_, _)
                | ReactorField::ChildOutput(_, _) => continue,
                ReactorField::Input(name, schema) => {
                    ports.inputs.insert(
                        name.clone(),
                        (
                            *schema,
                            TopologyInput {
                                id: topology.port(
                                    name,
                                    PortDirection::Input,
                                    position,
                                    self.declaration.bank(name)?,
                                )?,
                                declaration: topology.declaration,
                                payload: PhantomData,
                            },
                        ),
                    );
                }
                ReactorField::Output(name, schema) => {
                    ports.outputs.insert(
                        name.clone(),
                        (
                            *schema,
                            TopologyOutput {
                                id: topology.port(
                                    name,
                                    PortDirection::Output,
                                    position,
                                    self.declaration.bank(name)?,
                                )?,
                                declaration: topology.declaration,
                                payload: PhantomData,
                            },
                        ),
                    );
                }
                ReactorField::Logical(name, nanos, mode, _)
                | ReactorField::Physical(name, nanos, mode, _) => {
                    topology.builder().add_action(
                        ActionId::from_path(root.path().append_name(name.as_str())?),
                        root.clone(),
                        if matches!(field, ReactorField::Physical(..)) {
                            ActionKind::Physical {
                                minimum_delay: Some(time::Duration::nanoseconds(*nanos as i64)),
                            }
                        } else {
                            ActionKind::Logical {
                                minimum_delay: Some(time::Duration::nanoseconds(*nanos as i64)),
                            }
                        },
                        actions.len() as u32,
                        mode.as_deref().map(mode_id).transpose()?,
                    )?;
                    actions.insert(name);
                }
                ReactorField::ScopedTimer(name, nanos, ..)
                | ReactorField::Timer(name, nanos)
                | ReactorField::Periodic(name, nanos, _) => {
                    topology.builder().add_action(
                        ActionId::from_path(root.path().append_name(name.as_str())?),
                        root.clone(),
                        ActionKind::Timer {
                            offset: Some(time::Duration::nanoseconds(*nanos as i64)),
                            period: match field {
                                ReactorField::Periodic(_, _, p)
                                | ReactorField::ScopedTimer(_, _, Some(p), _) => {
                                    Some(time::Duration::nanoseconds(*p as i64))
                                }
                                _ => None,
                            },
                        },
                        actions.len() as u32,
                        match field {
                            ReactorField::ScopedTimer(_, _, _, mode) => Some(mode_id(mode)?),
                            _ => None,
                        },
                    )?;
                    actions.insert(name);
                }
            }
        }
        for (position, method) in self.declaration.reactions.iter().enumerate() {
            let mut targets = BTreeMap::new();
            for trigger in &method.triggers {
                let name = match trigger {
                    ReactionTrigger::Reset => continue,
                    ReactionTrigger::Startup => "__startup",
                    ReactionTrigger::Shutdown => "__shutdown",
                    ReactionTrigger::Field(name) => name,
                };
                targets.insert(name, ReactionRelationFlags::TRIGGER);
            }
            for argument in &method.arguments {
                let flags = match argument {
                    ReactionArgument::Aggregate(..)
                    | ReactionArgument::Transition(..)
                    | ReactionArgument::Tag
                    | ReactionArgument::Stop => continue,
                    ReactionArgument::Presence(_)
                    | ReactionArgument::Read(_)
                    | ReactionArgument::OptionalRead(_) => ReactionRelationFlags::USE,
                    ReactionArgument::Schedule(_) | ReactionArgument::Write(_) => {
                        ReactionRelationFlags::EFFECT
                    }
                };
                targets
                    .entry(argument.name().expect("port argument"))
                    .and_modify(|previous| *previous |= flags)
                    .or_insert(flags);
            }
            let mut positions = [0, 0];
            let mut relations = Vec::new();
            for (name, flags) in targets {
                let path = self.declaration.field_path(root.path(), name)?;
                let action = actions.contains(name);
                let target = if action {
                    ReactionRelationTarget::Action(ActionId::from_path(path))
                } else {
                    ReactionRelationTarget::Port(PortId::from_path(path))
                };
                let index = &mut positions[usize::from(action)];
                relations.push(ReactionRelation::new(target, flags, *index));
                *index += 1;
            }
            let mode = method.mode.as_deref().map(mode_id).transpose()?;
            topology.builder().add_reaction(
                ReactionId::from_path(root.path().append_name(method.name.as_str())?),
                root.clone(),
                relations,
                ReactionOptions {
                    declaration_position: position as u32,
                    enabled_modes: mode.iter().cloned().collect(),
                    reset_modes: mode
                        .iter()
                        .filter(|_| method.triggers.contains(&ReactionTrigger::Reset))
                        .cloned()
                        .collect(),
                    mode,
                    transition: method
                        .transitions()
                        .next()
                        .map(|(name, kind)| mode_id(name).map(|id| ModeTransition::new(id, kind)))
                        .transpose()?,
                },
            )?;
        }
        Ok(ports)
    }
}
