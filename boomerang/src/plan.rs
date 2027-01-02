//! Adapt the portable visitor and method descriptors to the builder.
//!
//! Use [`build`] to resolve an implementation's resources and method signatures without creating reactor state.
//! Use [`build_with`] when the adapter supplies clock, bank or deadline information.
//! A [`Method`] records the resolved paths. [`InvokeMethod`] uses those paths to construct a callback frame.

use super::*;
use crate::builder::authoring as host;
pub use host::{BankProjection, ChildKey, Instance};
/// One configured resource with its resolved path and declaration kind.
pub type Field = host::Field<Kind>;
/// Resolved resources, children and reaction methods for one implementation.
pub type Plan = host::Plan<Kind, Role>;
/// A reaction with resolved resource paths and parameter roles.
pub type Method<'a> = host::Method<'a, Kind, Role>;

impl host::ResourceKind for Kind {
    fn shape(self) -> host::Shape {
        use host::Shape;
        match self {
            Self::Input => Shape::Input,
            Self::Output => Shape::Output,
            Self::Timer { period, offset } => Shape::Timer {
                offset,
                period: Some(period),
            },
            Self::Once(offset) => Shape::Timer {
                offset,
                period: None,
            },
            Self::Logical(ns) => Shape::Logical(ns),
            Self::Physical(ns) => Shape::Physical(ns),
            Self::Deadline(ns) => Shape::Deadline(ns),
            Self::Modes(initial) => Shape::Modes(initial),
        }
    }
    fn can_trigger(self, child: bool) -> bool {
        Role::Read.allows(self, child) || Role::Presence.allows(self, child)
    }
}
impl From<host::Access> for Role {
    fn from(access: host::Access) -> Self {
        use crate::builder::compiler::ModeTransitionKind;
        use host::Access;
        match access {
            Access::Read => Self::Read,
            Access::Write => Self::Write,
            Access::Presence => Self::Presence,
            Access::Schedule => Self::Schedule,
            Access::Tag => Self::Tag,
            Access::Stop => Self::Stop,
            Access::Transition(ModeTransitionKind::Reset) => Self::Reset,
            Access::Transition(ModeTransitionKind::History) => Self::History,
            Access::Deadline => Self::Deadline,
            Access::Clock => Self::Clock,
            Access::Bank => Self::Bank,
            Access::Invalid => Self::Invalid,
        }
    }
}
impl host::ParameterRole for Role {
    type Kind = Kind;
    fn access(self) -> host::Access {
        use host::Access;
        match self {
            Self::Read => Access::Read,
            Self::Write => Access::Write,
            Self::Schedule => Access::Schedule,
            Self::Tag => Access::Tag,
            Self::Stop => Access::Stop,
            Self::Presence => Access::Presence,
            Self::Reset => Access::Transition(crate::builder::compiler::ModeTransitionKind::Reset),
            Self::History => {
                Access::Transition(crate::builder::compiler::ModeTransitionKind::History)
            }
            Self::Deadline => Access::Deadline,
            Self::Clock => Access::Clock,
            Self::Bank => Access::Bank,
            Self::Invalid | Self::Transition => Access::Invalid,
        }
    }
    fn accepts(self, kind: Kind, child: bool) -> bool {
        self.allows(kind, child)
    }
}
/// Configurations share the keys issued by the parent collector.
pub(crate) type ChildConfigs = tinymap::TinySecondaryMap<ChildKey, ChildConfig>;
/// Carries child setup data across the parent traversal.
pub(crate) struct ChildConfig {
    /// Owns the configuration until the selected adapter takes it.
    pub config: Box<dyn Any>,
    /// Creates a hosted child when the selected implementation supports it.
    #[cfg(feature = "hosted")]
    pub registration: Option<Registration>,
    /// Resolves the child declaration on the build host.
    pub metadata: metadata::ChildMetadata,
}
/// Collects fields and checks mode consistency across resources.
struct Traversal<'a> {
    /// First mode group in the declaration or its selectors.
    scope_group: Option<TypeId>,
    /// Records a mismatch between mode group types.
    invalid_scope: bool,
    /// Builds the field and child catalog in traversal order.
    collector: &'a mut host::Collector<Kind>,
    /// Optional destination for child configurations that leave the parent.
    configs: Option<&'a mut ChildConfigs>,
}

impl Visitor for Traversal<'_> {
    fn configured_child(
        &mut self,
        implementation: TypeId,
        #[cfg(feature = "hosted")] registration: Option<Registration>,
        metadata: metadata::ChildMetadata,
        take: &mut dyn FnMut() -> Option<Box<dyn Any>>,
    ) {
        let key = self.collector.child(implementation);
        if let Some(configs) = self.configs.as_mut() {
            if let Some(config) = take() {
                configs.insert(
                    key,
                    ChildConfig {
                        config,
                        #[cfg(feature = "hosted")]
                        registration,
                        metadata,
                    },
                );
            }
        }
    }
    fn child(&mut self, implementation: TypeId) {
        self.collector.child(implementation);
    }
    fn end_child(&mut self) {
        self.collector.end_child()
    }
    fn mode(&mut self, mode: Option<ModeScope>) {
        if let Some(scope) = mode {
            self.invalid_scope |= *self.scope_group.get_or_insert(scope.group) != scope.group;
        }
        self.collector.mode(mode.map(|scope| scope.name))
    }
    fn index(&mut self, index: usize, width: usize) {
        self.collector.index(index, width)
    }
    fn end_index(&mut self) {
        self.collector.end_index()
    }
    fn enter(&mut self, name: &str) {
        self.collector.enter(name)
    }
    fn exit(&mut self) {
        self.collector.exit()
    }
    fn leaf(&mut self, leaf: Leaf) {
        if matches!(leaf.kind, Kind::Modes(_)) {
            self.invalid_scope |= *self.scope_group.get_or_insert(leaf.payload) != leaf.payload;
        }
        self.collector.leaf(leaf.kind, leaf.payload)
    }
}
/// Resolve the configuration without optional clock, bank or deadline information.
/// Return a diagnostic if a declaration or callback binding is invalid.
pub fn build<I: Describe>(config: &<I::Declaration as Reactor>::Config) -> Result<Plan, String> {
    build_with::<I>(config, Info::default())
}
/// Resolve the configuration against the optional capabilities present in `info`.
/// Only their availability affects resolution. Each invocation supplies its own values.
pub fn build_with<I: Describe>(
    config: &<I::Declaration as Reactor>::Config,
    info: Info,
) -> Result<Plan, String> {
    collect_plan::<I>(config, info, None)
        .map_err(|cause| format!("{}::{cause}", core::any::type_name::<I>()))
}

/// Transfer every configured child once before either adapter publishes the tree.
pub(crate) fn configured_plan<I: Describe>(
    name: &str,
    config: &<I::Declaration as Reactor>::Config,
) -> anyhow::Result<(Plan, ChildConfigs)> {
    let mut configs = ChildConfigs::new();
    let plan = collect_plan::<I>(config, Info::default(), Some(&mut configs))
        .map_err(anyhow::Error::msg)?;
    anyhow::ensure!(
        plan.children().len() == configs.len(),
        "missing child configuration in {name}"
    );
    Ok((plan, configs))
}

/// Checks resource scopes and resolves callback parameters against available capabilities.
fn collect_plan<I: Describe>(
    config: &<I::Declaration as Reactor>::Config,
    info: Info,
    configs: Option<&mut ChildConfigs>,
) -> Result<Plan, String> {
    let mut collector = host::Collector::default();
    let mut traversal = Traversal {
        scope_group: None,
        invalid_scope: false,
        collector: &mut collector,
        configs,
    };
    I::Declaration::interface(config)?.visit(&mut traversal);
    traversal.collector.begin_private();
    I::Declaration::configure(config)?.visit(&mut traversal);
    if traversal.invalid_scope {
        return Err("resource selector does not match the declared mode group".into());
    }
    let available = host::Availability {
        clock: info.clock.is_some(),
        bank: info.bank.is_some(),
        deadline: info.deadline.is_some(),
    };
    I::describe(|rows| {
        let signatures: Vec<_> = rows
            .iter()
            .map(|s| host::Signature {
                id: s.id,
                mutable: s.mutable,
                priority: s.priority,
                effect: s.effect,
                mode: s.mode,
                deadline: s.deadline,
                triggers: s.triggers,
                inferred_trigger: s.inferred_trigger(),
                args: s
                    .args
                    .iter()
                    .map(|a| host::Parameter {
                        role: a.role,
                        path: a.path,
                        payload: a.payload,
                        bank: a.bank,
                        trigger: a.trigger,
                        required: a.required,
                    })
                    .collect(),
            })
            .collect();
        collector.resolve(TypeId::of::<I>(), &signatures, available)
    })
}
/// Bind a validated method to a concrete reactor implementation.
///
/// A binding error prevents invocation. After invocation, inspect both the report and the
/// command result. A rejected command cannot undo a device commitment.
pub trait InvokeMethod {
    /// Invoke the method with the default tag and no optional context values.
    fn call<I: ReactorImplementation>(
        &self,
        state: &mut I,
        values: &[(&str, &dyn Any)],
        sink: &dyn Sink,
    ) -> Result<(OutputOutcome, ReactionResult), Error>;
    /// Invoke the method with explicit timing and bank information.
    /// The adapter matches input paths against the resolved parameters before it calls the reaction.
    fn call_with<I: ReactorImplementation>(
        &self,
        state: &mut I,
        values: &[(&str, &dyn Any)],
        sink: &dyn Sink,
        info: Info,
    ) -> Result<(OutputOutcome, ReactionResult), Error>;
}
impl InvokeMethod for Method<'_> {
    fn call<I: ReactorImplementation>(
        &self,
        state: &mut I,
        values: &[(&str, &dyn Any)],
        sink: &dyn Sink,
    ) -> Result<(OutputOutcome, ReactionResult), Error> {
        self.call_with(state, values, sink, Info::default())
    }
    fn call_with<I: ReactorImplementation>(
        &self,
        state: &mut I,
        values: &[(&str, &dyn Any)],
        sink: &dyn Sink,
        info: Info,
    ) -> Result<(OutputOutcome, ReactionResult), Error> {
        if TypeId::of::<I>() != self.owner() {
            return Err("wrong implementation");
        }
        // Store bank members in one buffer. Scalar arguments require no member allocation.
        let lookup = |path: &str| {
            values
                .iter()
                .find(|(name, _)| *name == path)
                .map(|(_, v)| *v)
        };
        let members: Vec<_> = self
            .members()
            .flatten()
            .map(|path| Member {
                path,
                value: lookup(path),
            })
            .collect();
        let mut remaining = members.as_slice();
        let slots = self
            .args()
            .iter()
            .zip(self.members())
            .map(|((path, role), paths)| {
                let (members, rest) = remaining.split_at(paths.len());
                remaining = rest;
                Slot {
                    members,
                    path,
                    role: *role,
                    value: lookup(path),
                }
            });
        let mut arguments = tinymap::HeapTinyMapBuilder::heap();
        arguments
            .try_extend_exact(slots)
            .map_err(|_| "callback argument capacity")?;
        let arguments = arguments.seal();
        let frame = Frame::new(arguments.as_ref(), info, sink);
        Ok(frame.finish(state.invoke(self.index(), &frame)))
    }
}
