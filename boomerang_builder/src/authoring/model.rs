//! Resource declarations and the bindings that the host resolves for one reactor.

use boomerang_runtime_types::{binding::MethodIndex, image::DeadlineMiss};
use core::any::TypeId;

/// Resource properties that affect scheduling. All durations use nanoseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// A port that receives values from a connection.
    Input,
    /// A port that publishes values to connected inputs.
    Output,
    /// An event source that fires once or repeats at a fixed interval.
    Timer {
        /// Delay before the first event.
        offset: u64,
        /// Positive interval between events. Use `None` for a single event.
        period: Option<u64>,
    },
    /// A logical action with the specified minimum delay.
    Logical(u64),
    /// A physical action with the specified minimum delay.
    Physical(u64),
    /// Maximum delay from the mapped logical tag to the start of a reaction.
    Deadline(u64),
    /// A mode group and the name of its initial mode.
    Modes(&'static str),
}

/// Operation that one callback parameter requests.
///
/// [`Collector::resolve`](super::Collector::resolve) checks access against the resource
/// and the capabilities of the execution adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// Borrow a port or action payload at the current tag.
    Read,
    /// Check whether an action or timer is present without borrowing its payload.
    Presence,
    /// Publish a value to a local output or a child input.
    Write,
    /// Schedule a future action occurrence.
    Schedule,
    /// Read the logical time and microstep of this invocation.
    Tag,
    /// Request graceful shutdown.
    Stop,
    /// Read the physical clock sample from the execution adapter.
    Clock,
    /// Read the index of this reactor in its bank.
    Bank,
    /// Read deadline information for this reaction or its handler.
    Deadline,
    /// Request a reset or history transition to the mode named by the parameter.
    Transition(crate::compiler::ModeTransitionKind),
    /// Reject a parameter whose role does not specify a valid operation.
    Invalid,
}

/// Describe a resource without constructing its runtime storage.
pub trait ResourceKind: Copy {
    /// Return the configured properties used to build a compiler declaration.
    fn shape(self) -> Shape;
    /// Return whether this resource can activate the enclosing reactor's callback.
    /// Set `child` for a port on a direct child of that reactor.
    fn can_trigger(self, child: bool) -> bool;
}

/// Define which resources a callback parameter can use.
pub trait ParameterRole: Copy {
    /// Resource classification supplied by the same authoring adapter.
    type Kind: ResourceKind;
    /// Return the operation that this parameter requests.
    fn access(self) -> Access;
    /// Check the resource kind and ownership before the resolver checks the payload type.
    /// For example, a parent reads a child output and writes a child input.
    fn accepts(self, kind: Self::Kind, child: bool) -> bool;
}

/// Optional invocation data that the execution adapter can supply.
/// These flags describe availability during resolution. The adapter supplies values at execution.
#[derive(Clone, Copy)]
pub struct Availability {
    /// The adapter supplies a physical clock sample.
    pub clock: bool,
    /// The current reactor has a bank index.
    pub bank: bool,
    /// The adapter supplies deadline information to timed reactions and their handlers.
    pub deadline: bool,
}

/// One parameter before the resolver selects a resource.
pub struct Parameter<R> {
    /// Requested access and resource compatibility rules.
    pub role: R,
    /// Relative selector, such as `sensors[1].value`. An empty string requests inference.
    pub path: &'static str,
    /// Host type of the value. Use the type ID of `()` for a parameter without a payload.
    pub payload: TypeId,
    /// Select all members of one bank in index order.
    pub bank: bool,
    /// Add the selected resource to the activation sources.
    pub trigger: bool,
    /// Require a present value. The selected resource must be the sole trigger.
    pub required: bool,
}

/// Callback requirements in source order, before resource binding.
pub struct Signature<'a, R> {
    /// Method name within the reactor implementation.
    pub id: &'static str,
    /// The receiver needs exclusive access to reactor state.
    pub mutable: bool,
    /// External operation contract, or None for an ordinary callback.
    pub effect: Option<boomerang_runtime_types::image::EffectContract>,
    /// Lower values execute first among eligible methods. Portable declarations require nonnegative values.
    pub priority: i32,
    /// Mode that enables this method. An empty string permits all modes.
    pub mode: &'static str,
    /// Named deadline resource and the selected response to a late start.
    pub deadline: Option<(&'static str, DeadlineMiss<&'static str>)>,
    /// Explicit activation sources, including resource paths, `startup`, `shutdown`, or a mode's `reset`.
    pub triggers: &'a [&'static str],
    /// Parameters in method signature order, excluding the receiver.
    pub args: Vec<Parameter<R>>,
    /// Zero-based argument index to use when no explicit trigger exists.
    pub inferred_trigger: Option<usize>,
}

/// One resource at a concrete path relative to the reactor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field<K> {
    /// Field names and bank indices, such as `sensors[1].value`.
    pub path: String,
    /// Configured resource properties.
    pub kind: K,
    /// Process-local Rust type identity for payload checks.
    pub payload: TypeId,
    /// The field belongs to the reactor's public interface.
    pub public: bool,
    /// Owning child key for a port exposed to the parent.
    pub child: Option<ChildKey>,
    /// Mode that owns this field, if the declaration limits its scope.
    pub mode: Option<&'static str>,
    /// Bank path without the index, zero-based member index, and total width.
    /// For example, `sensors[1].value` in a three-member bank selects index 1 of `sensors.value` with width 3.
    pub projection: Option<super::BankProjection>,
}

tinymap::key_type!(
    /// Position of a direct child in a configured plan and its projected handle table.
    pub ChildKey
);

/// A direct child whose configuration comes from its parent reactor.
#[derive(Debug)]
pub struct Instance {
    /// Path from the parent, including any bank index.
    pub path: String,
    /// Bank name, index and width supplied by the parent traversal.
    pub projection: Option<super::BankProjection>,
    /// Host type identity of the selected child implementation.
    pub implementation: TypeId,
    /// Parent mode that enables the child, if any.
    pub mode: Option<&'static str>,
}

tinymap::key_type!(
    /// A resource in the collected plan, before child declarations enter the compiler.
    pub(super) ResourceKey
);
tinymap::key_type!(
    /// A resolved aggregate shared by triggers and callback parameters.
    pub(super) BankKey
);

/// A resolved target in one plan. Context arguments have no resource target.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub(super) enum Target {
    /// A single field, including a selected lane.
    Field(ResourceKey),
    /// An entire bank in numeric order.
    Bank(BankKey),
}

/// Bank members refer to fields owned by the same plan.
pub(super) type Banks = tinymap::TinyMap<BankKey, super::Bank<ResourceKey>>;

/// Binding for one argument in signature order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Binding {
    /// Resolved field or bank, if this argument uses one.
    pub target: Option<Target>,
    /// Whether the callback needs a value on every activation.
    pub required: bool,
}

/// A callback with resolved arguments, activation sources, and an optional deadline handler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ResolvedMethod<R> {
    /// Local dispatch guard for the callback owner. Never serialize this Rust type ID.
    pub(super) owner: TypeId,
    /// Local signature position before handler grouping.
    pub(super) index: MethodIndex,
    /// Resource bindings in parameter order.
    pub(super) bindings: Vec<Binding>,
    /// Lifecycle events and resolved activation targets.
    pub(super) activation: Vec<crate::compiler::ReactionTrigger<Target>>,
    /// Authored method identifier for diagnostics and dispatch.
    pub(super) id: &'static str,
    /// Resource paths that activate the callback.
    pub(super) triggers: Vec<String>,
    /// Resolved resource paths and roles in parameter order.
    pub(super) args: Vec<(String, R)>,
    /// Sort key for reaction execution order.
    pub(super) priority: i32,
    /// Whether the callback takes exclusive access to reactor state.
    pub(super) mutable: bool,
    /// Mode that enables this callback.
    pub(super) mode: &'static str,
    /// Whether the callback has external effects.
    pub(super) effect: Option<boomerang_runtime_types::image::EffectContract>,
    /// Time limit in nanoseconds and response to a missed deadline.
    pub(super) deadline: Option<(u64, DeadlineMiss<&'static str>)>,
    /// Resolved callback for a missed deadline.
    pub(super) handler: Option<Box<ResolvedMethod<R>>>,
}
/// A callback and its resources borrowed from a single resolved plan.
#[derive(Debug, Clone, Copy)]
pub struct Method<'a, K, R> {
    /// Owner of the resources referenced by the callback.
    plan: &'a Plan<K, R>,
    /// Primary reaction or deadline handler.
    row: &'a ResolvedMethod<R>,
}

impl<'a, K, R> Method<'a, K, R> {
    /// Position in the local signature list before deadline handlers are grouped.
    pub fn index(&self) -> MethodIndex {
        self.row.index
    }
    /// Return the process-local type ID of the implementation that owns this callback.
    pub fn owner(&self) -> TypeId {
        self.row.owner
    }
    /// Visit concrete member paths for each argument. Scalar arguments have no members.
    pub fn members(&self) -> impl ExactSizeIterator<Item = impl ExactSizeIterator<Item = &str>> {
        self.row.bindings.iter().map(|binding| {
            let members = match binding.target {
                Some(Target::Bank(key)) => &self.plan.banks[key][..],
                _ => &[],
            };
            members
                .iter()
                .map(|key| self.plan.fields[*key].path.as_str())
        })
    }
    /// Return the method name used for diagnostics and dispatch.
    pub fn id(&self) -> &'static str {
        self.row.id
    }
    /// Return the activation paths and lifecycle events. A handler inherits these from its primary reaction.
    pub fn triggers(&self) -> &'a [String] {
        &self.row.triggers
    }
    /// Return each resolved path and role in signature order. Context parameters can have an empty path.
    pub fn args(&self) -> &'a [(String, R)] {
        &self.row.args
    }
    /// Return the callback that replaces this method on a deadline miss, if configured.
    pub fn handler(&self) -> Option<Self> {
        self.row.handler.as_deref().map(|row| Self {
            plan: self.plan,
            row,
        })
    }
    /// Return whether this method reports an external effect outcome.
    pub fn effect(&self) -> bool {
        self.row.effect.is_some()
    }
    /// Return the enabling mode name, or an empty string for unrestricted execution.
    pub fn mode(&self) -> &'static str {
        self.row.mode
    }
}

/// Resolved resources and callbacks for one reactor configuration.
#[derive(Debug)]
pub struct Plan<K, R> {
    /// Direct children in traversal order.
    pub(super) children: tinymap::TinyMap<ChildKey, Instance>,
    /// Interface ports followed by private resources and child ports.
    pub(super) fields: tinymap::TinyMap<ResourceKey, Field<K>>,
    /// Aggregate membership in numeric order.
    pub(super) banks: Banks,
    /// Primary reactions in declaration order. Each reaction retains its own deadline handler.
    pub(super) methods: Vec<ResolvedMethod<R>>,
}
impl<K, R> Plan<K, R> {
    /// Direct children keyed by their position within this plan.
    pub fn children(&self) -> &tinymap::TinyMap<ChildKey, Instance> {
        &self.children
    }

    /// Transfer the child declarations to an export after projection.
    pub fn into_children(self) -> tinymap::TinyMap<ChildKey, Instance> {
        self.children
    }

    /// Resources in declaration order. Their positions remain fixed after resolution.
    pub fn fields(&self) -> &[Field<K>] {
        self.fields.as_view().as_slice()
    }

    /// Primary methods in declaration order. Each method retains its handler.
    pub fn methods(&self) -> impl ExactSizeIterator<Item = Method<'_, K, R>> {
        self.methods.iter().map(|row| Method { plan: self, row })
    }

    /// Return primary methods in ascending priority order. Equal priorities retain declaration order.
    pub fn ordered(&self) -> Vec<Method<'_, K, R>> {
        let mut rows: Vec<_> = self.methods().collect();
        rows.sort_by_key(|m| m.row.priority);
        rows
    }
}
