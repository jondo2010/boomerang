//! Import configured reactor declarations without constructing target state.
use super::*;
use crate::authoring::BankProjection;
use crate::descriptor::{DescriptorBounds, DescriptorBuildError};
use boomerang_runtime_types::image::DeadlineMiss;
use std::any::TypeId;

/// A stable cross-target payload key and its process-local Rust identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PayloadSchema {
    /// Only this key contributes to the descriptor fingerprint.
    pub key: &'static str,
    /// Used for typed topology handles within this compilation.
    pub local: TypeId,
}

impl PayloadSchema {
    /// Use the same payload representation as configured interfaces.
    pub(crate) fn of<T: 'static>(key: &'static str) -> Self {
        Self {
            key,
            local: TypeId::of::<T>(),
        }
    }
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
    pub(crate) fn name(&self) -> &str {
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
pub enum ReactionTrigger<F = String> {
    /// Reactor startup.
    Startup,
    /// Entry into the owning mode through reset.
    Reset,
    /// Reactor shutdown.
    Shutdown,
    /// Named local input or timer.
    Field(F),
}

/// Arguments in invocation order. Context capabilities occupy no port slots.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ReactionArgument<F = String> {
    /// One parameter spanning the next contiguous port arguments.
    Aggregate(String, u32),
    /// Named transition authority.
    Transition(String, ModeTransitionKind),
    /// Borrow a local input.
    Read(F),
    /// Borrow a possibly absent local input.
    OptionalRead(F),
    /// Schedule a unit logical action.
    Schedule(F),
    /// Current-tag action or timer presence.
    Presence(F),
    /// Current logical tag.
    Tag,
    /// Graceful shutdown authority.
    Stop,
    /// Publish to a local output.
    Write(F),
}

impl<F> ReactionArgument<F> {
    /// Return the field for an argument that binds one resource.
    pub(crate) fn field(&self) -> Option<&F> {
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

impl ReactionArgument {
    /// Resolve an imported field name.
    pub(crate) fn name(&self) -> Option<&str> {
        self.field().map(String::as_str)
    }
}

/// A method signature with handles during authoring or names during import.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReactionDeclaration<F = String> {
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
    pub triggers: Vec<ReactionTrigger<F>>,
    /// Positional parameters, including non-port capabilities.
    pub arguments: Vec<ReactionArgument<F>>,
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
    /// A handle came from a different reactor definition.
    #[error("resource belongs to a different reactor definition")]
    ForeignPort,
    /// A typed declaration table reached its capacity.
    #[error(transparent)]
    Capacity(#[from] tinymap::TinyMapError),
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
    /// Empty, incomplete or inconsistent bank declaration.
    #[error("invalid bank declaration for `{0}`")]
    InvalidBank(String),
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

/// Recover bank metadata only for imports that supply concrete names without a shape.
fn import_named_banks(
    fields: &[ReactorField],
    projections: &mut [Option<BankProjection>],
) -> Result<(), DeclarationError> {
    let mut widths = BTreeMap::new();
    let mut parsed = Vec::new();
    for (field, slot) in fields.iter().zip(projections) {
        if !matches!(
            field,
            ReactorField::Input(..)
                | ReactorField::Output(..)
                | ReactorField::Child(..)
                | ReactorField::ScopedChild(..)
                | ReactorField::ChildInput(..)
                | ReactorField::ChildOutput(..)
        ) {
            continue;
        }
        let name = field.name();
        let value = name.rsplit_once('[').and_then(|(prefix, tail)| {
            let (index, suffix) = tail.split_once(']')?;
            let index = index.parse::<u32>().ok()?;
            let base = format!("{prefix}{suffix}");
            *widths.entry(base.clone()).or_insert(0u32) += 1;
            Some((base, prefix.matches('.').count(), index))
        });
        if let Some((base, segment, index)) = value {
            parsed.push((slot, base, segment, index));
        }
    }
    for (slot, base, segment, index) in parsed {
        let member = BankMember::new(index, widths[&base])
            .map_err(|_| DeclarationError::Port(base.clone()))?;
        *slot = Some(BankProjection {
            base: base.into(),
            segment,
            member,
        });
    }
    Ok(())
}

/// Split a trailing numeric index from its bank name.
pub(super) fn lane(name: &str) -> Option<(&str, u32)> {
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

impl ReactorDeclaration {
    /// A resource group and a public port group can both contain dots.
    /// Resolve the boundary using the declared children.
    pub(super) fn child_port<'a>(&'a self, path: &'a str) -> Option<(&'a str, &'a str)> {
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
        self.resolve_version(1, bounds, &[])
    }

    /// Resolve the public contract version selected for this implementation.
    pub fn resolve_version(
        self,
        version: u64,
        bounds: DescriptorBounds,
        senders: &[(&str, TypeId)],
    ) -> Result<ConfiguredComponent, DeclarationError> {
        let mut projections = vec![None; self.fields.len()];
        import_named_banks(&self.fields, &mut projections)?;
        self.resolve_projected(version, bounds, senders, projections)
    }
}

impl ReactionDeclaration {
    /// Iterate over the requested mode changes and their transition kinds.
    pub(super) fn transitions(&self) -> impl Iterator<Item = (&str, ModeTransitionKind)> {
        self.arguments.iter().filter_map(|arg| match arg {
            ReactionArgument::Transition(name, kind) => Some((name.as_str(), *kind)),
            _ => None,
        })
    }
}
