//! Reactor contracts and typed callback frames.
//!
//! [`Reactor`] defines the public interface, private resources and configuration.
//! [`Describe`] supplies the reaction signatures that the compiler checks against those resources.
//! [`Initialize`] consumes the configuration to construct state after validation.
//! Each call to [`ReactorImplementation::invoke`] borrows a [`Frame`] for that invocation only.

use super::*;
pub use boomerang_runtime_types::binding::MethodIndex;
pub use boomerang_runtime_types::effects::{DirectOutcome, OutputOutcome};
pub use boomerang_runtime_types::image::{DeadlineMiss, EffectContract};
/// Static diagnostic returned by reactor configuration, initialization or execution.
pub type Error = &'static str;
/// Result of a reaction that completes successfully or reports a reactor error.
pub type ReactionResult = Result<(), Error>;

/// A callback returns a report or a binding error.
pub type InvocationResult = Result<OutputOutcome, Error>;

/// Public shape and private resources for one configured instance.
pub trait Reactor {
    /// Public ports that a parent reactor or topology can connect.
    type Interface: Resource + Default;
    /// Private resources such as actions, timers, modes and child reactors.
    type Resources: Resource;
    /// Declare internal wiring once per configured instance.
    #[cfg(feature = "builder")]
    fn connections(
        _: &topology::ReactorPorts<Self>,
        _: &topology::ReactorChildren<Self>,
    ) -> impl IntoIterator<Item = topology::Connection>
    where
        Self: Sized,
        Self::Interface: topology::ParentField,
        Self::Resources: topology::ChildField,
    {
        core::iter::empty()
    }
    /// Per-instance data used to configure the declaration and initialize its state.
    type Config;
    /// Build the private resource tree from a borrowed configuration.
    /// The configuration remains available for state initialization.
    fn configure(config: &Self::Config) -> Result<Self::Resources, Error>;
    /// Build the public port layout. Override the default when the layout depends on the configuration.
    fn interface(_: &Self::Config) -> Result<Self::Interface, Error> {
        Ok(Default::default())
    }
}
/// Construct instance state after the compiler validates the complete graph.
///
/// Mark a constructor that takes the configuration and returns `Self` with `#[init]`.
/// Use `#[init(fallible)]` if the constructor returns `Result<Self, Error>`.
pub trait Initialize: ReactorImplementation {
    /// Declare optional host services for validation before component installation.
    #[cfg(feature = "hosted")]
    fn hosted_requirements(
        _: &<Self::Declaration as Reactor>::Config,
    ) -> Option<&crate::builder::InitializerCapabilities> {
        None
    }
    /// Consume the instance configuration and construct its initial state.
    /// Return an error to stop startup if the state cannot be initialized.
    fn initialize(config: <Self::Declaration as Reactor>::Config) -> Result<Self, Error>;
}
/// Support for reaction blocks without an explicit initializer.
#[doc(hidden)]
pub mod initialization {
    use super::*;

    /// Only the reactions macro opts a state into automatic construction.
    pub trait Automatic: ReactorImplementation {}

    impl<T> Initialize for T
    where
        T: Automatic + Default,
        T::Declaration: Reactor<Config = ()>,
    {
        fn initialize(_: ()) -> Result<Self, Error> {
            Ok(Self::default())
        }
    }

    /// Prefer inherent items when Rust can prove the initializer bounds.
    pub struct State<T>(PhantomData<T>);

    /// Keep descriptions available for states that lack a constructor.
    pub trait DescriptionOnly {
        const AVAILABLE: bool = false;
        #[cfg(feature = "hosted")]
        fn registration() -> Option<crate::Registration> {
            None
        }
    }
    impl<T> DescriptionOnly for State<T> {}

    impl<T: Automatic + Initialize> State<T> {
        pub const AVAILABLE: bool = true;
    }

    #[cfg(feature = "hosted")]
    impl<T: Automatic + Initialize + Send> State<T>
    where
        <T::Declaration as Reactor>::Config: 'static,
    {
        pub fn registration() -> Option<crate::Registration> {
            Some(crate::Registration::of::<T>(T::implementation_name()))
        }
    }
}

/// Typed constructor shared by generated and runtime-compiled adapters.
#[doc(hidden)]
pub trait InitializeWithSenders: ReactorImplementation {
    /// Producer handles in initializer argument order.
    type Senders;
    /// Construct state with the validated platform handles.
    fn initialize_with_senders(
        config: <Self::Declaration as Reactor>::Config,
        senders: Self::Senders,
    ) -> Result<Self, Error>;
}

/// Supply signatures without constructing executable state.
pub trait Describe: Sized + 'static {
    /// Reactor declaration that supplies the interface, resources and configuration for this implementation.
    type Declaration: Reactor;
    /// Public declaration identity shared by alternative state implementations.
    fn declaration_name() -> &'static str {
        core::any::type_name::<Self::Declaration>()
    }
    /// Local physical action paths and payload identities in parameter order.
    #[doc(hidden)]
    const SENDERS: &'static [(&'static str, TypeId)] = &[];
    /// The initializer needs a native execution clock supplied by the hosted runner.
    #[doc(hidden)]
    const REQUIRES_CLOCK: bool = false;
    /// Source module and facade path for target construction when the implementation supplies an initializer.
    #[doc(hidden)]
    fn initializer_source() -> Option<(&'static str, &'static str)> {
        None
    }
    /// Stable default for ordinary declarations. Portable deployments can supply explicit IDs.
    fn implementation_name() -> &'static str {
        core::any::type_name::<Self>()
    }
    /// Return the factory registration when the implementation supports hosted execution.
    #[doc(hidden)]
    #[cfg(feature = "hosted")]
    fn registration() -> Option<crate::Registration>
    where
        <Self::Declaration as Reactor>::Config: 'static,
    {
        None
    }

    /// Lend the implementation's reaction signatures to `emit` in dispatch order.
    fn describe<T>(emit: impl FnOnce(&[Signature<'_>]) -> T) -> T;
}
/// Execute the reactions of a declaration against concrete instance state.
/// The `reactions` attribute generates this implementation for annotated methods.
pub trait ReactorImplementation: Describe {
    /// Invoke the method at its position in this implementation's signature list.
    fn invoke(&mut self, method: MethodIndex, frame: &Frame<'_>) -> InvocationResult;
}

tinymap::key_type!(
    /// Position of a parameter in one reaction signature.
    pub ArgumentIndex
);

/// Access that one reaction parameter requests from its invocation frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Borrow the current payload of a port or action.
    Read,
    /// Check whether a timer or action is present at this tag.
    Presence,
    /// The requested binding conflicts with the Rust parameter type.
    Invalid,
    /// Publish a value to an output or a direct child's input.
    Write,
    /// Request delivery of a value through an action.
    Schedule,
    /// Request graceful shutdown.
    Stop,
    /// Enter the target mode with reset semantics.
    Reset,
    /// Enter the target mode with history semantics.
    History,
    /// Read the invocation's logical tag.
    Tag,
    /// Read the physical clock sample.
    Clock,
    /// Read the current bank member index.
    Bank,
    /// Read the deadline information for this invocation.
    Deadline,
    /// Request a mode change before the binding selects reset or history semantics.
    Transition,
}
/// Access requirements for one Rust parameter before resource resolution.
#[derive(Clone, Copy, Debug)]
pub struct Arg {
    /// Whether this argument addresses an indexed collection.
    pub bank: bool,
    /// Whether an explicit read binding excludes this argument from trigger inference.
    pub read_only: bool,
    /// Operation that the parameter type and binding permit.
    pub role: Role,
    /// Local Rust type identity used to check the resource payload.
    pub payload: TypeId,
    /// Declared resource path. An empty path leaves selection to the resolver.
    pub path: &'static str,
    /// Whether the parameter explicitly triggers this reaction.
    pub trigger: bool,
    /// Whether the parameter requires a present value at callback entry.
    pub required: bool,
}
/// Description of a reaction before the builder resolves its resource paths.
#[derive(Clone)]
pub struct Signature<'a> {
    /// Use `#[priority(1)]` to assign an explicit reaction priority. The default is zero.
    pub priority: i32,
    /// Use `#[effect]` for an external operation.
    /// Return `()` for an unsupervised effect or a driver outcome for a supervised effect.
    pub effect: Option<EffectContract>,
    /// Use `#[deadline(limit, handler)]` to run a handler when the reaction starts late.
    /// Use `#[deadline(limit, policy = Skip)]` to skip the reaction on a miss.
    pub deadline: Option<(&'static str, DeadlineMiss<&'static str>)>,
    /// Use `#[mode(State::Active)]` to enable the reaction only in that mode.
    /// An empty name means that the reaction runs in all modes.
    pub mode: &'static str,
    /// Whether the method takes a mutable reference to reactor state.
    pub mutable: bool,

    /// Identifier used to dispatch this method within its implementation.
    pub id: &'static str,
    /// Explicit triggers from `#[reaction(...)]`.
    ///
    /// Use `#[reaction(startup)]`, `#[reaction(shutdown)]` or a resource such as `#[reaction(tick)]`.
    /// For `#[reaction]`, mark a parameter with `#[trigger(path)]` or supply one unambiguous trigger.
    pub triggers: &'a [&'static str],
    /// Parameter descriptions in method signature order.
    pub args: &'a [Arg],
}
/// Map a Rust parameter to its access requirements and borrowed value.
pub trait Param<'a>: Sized {
    /// Marker that the authoring macros use to check access at compile time.
    type Access;
    /// Rust payload type, or `()` for a capability without a payload.
    type Value: 'static;
    /// Describe the access requirements at the supplied path before resolution.
    fn arg(path: &'static str, trigger: bool) -> Arg;
    /// Borrow the argument at `index` from the validated frame for this invocation.
    fn get(f: &'a Frame<'a>, index: ArgumentIndex) -> Result<Self, Error>;
}
/// One member of an indexed callback argument.
pub struct Member<'a> {
    /// Resolved path of the individual member.
    pub path: &'a str,
    /// Payload at the current tag, or `None` when absent.
    pub value: Option<&'a dyn Any>,
}
/// One callback argument after the adapter resolves its path and access rules.
pub struct Slot<'a> {
    /// Members of an indexed argument. Scalar arguments use an empty slice.
    pub members: &'a [Member<'a>],
    /// Access permitted through this slot.
    pub role: Role,
    /// Resource path supplied by the adapter.
    pub path: &'a str,
    /// Current scalar value, if the slot supplies one.
    pub value: Option<&'a dyn Any>,
}
/// A writable argument and the path used by named command sinks.
#[derive(Clone, Copy)]
pub struct Destination<'a> {
    /// Position in the verified method signature.
    pub argument: ArgumentIndex,
    /// Selected bank member, or None for a scalar.
    pub member: Option<usize>,
    /// Resolved resource name for manual and routed callbacks.
    pub path: &'a str,
}

/// Receive commands from a reaction.
/// A rejected scheduling request must leave the original value in its publication slot.
pub trait Sink {
    /// Schedule a value at `path` with an additional delay in nanoseconds.
    fn schedule(
        &self,
        target: Destination<'_>,
        delay: u64,
        value: &mut dyn Publication,
    ) -> ReactionResult {
        self.command(Role::Schedule, target.path, delay, value.option())
    }
    /// Request a payload-free logical wakeup at an exact tag.
    #[cfg(feature = "replay")]
    fn wake_at(&self, _: Destination<'_>, _: Tag) -> ReactionResult {
        Err("unsupported exact wakeup")
    }
    /// Submit a control or scheduling command. The default adapter rejects unsupported commands.
    fn command(&self, _: Role, _: &str, _: u64, _: &mut dyn Any) -> ReactionResult {
        Err("unsupported command")
    }
    /// Submit an output value to the port at `path`.
    fn publish(&self, target: Destination<'_>, value: &mut dyn Publication) -> ReactionResult;
}
/// Inputs, capabilities and command destination for one callback.
/// The frame retains the first command failure until the adapter finishes the callback.
pub struct Frame<'a> {
    /// Arguments in callback signature order.
    pub(crate) slots: tinymap::TinyMapRef<'a, ArgumentIndex, Slot<'a>>,
    /// Logical tag and optional execution capabilities.
    pub(crate) info: Info,
    /// Retains command errors until the callback finishes.
    failure: core::cell::Cell<Option<Error>>,
    /// Routes commands to the execution adapter.
    pub(crate) sink: &'a dyn Sink,
}
impl<'a> Frame<'a> {
    /// Borrow a complete argument layout for exactly one callback.
    #[cfg(any(feature = "builder", feature = "portable"))]
    #[inline]
    pub(crate) fn new(
        slots: tinymap::TinyMapRef<'a, ArgumentIndex, Slot<'a>>,
        info: Info,
        sink: &'a dyn Sink,
    ) -> Self {
        Self {
            slots,
            info,
            sink,
            failure: Default::default(),
        }
    }

    /// Borrow a parameter from a validated callback frame.
    #[inline(always)]
    pub fn get<P: Param<'a>>(&'a self, index: ArgumentIndex) -> Result<P, Error> {
        P::get(self, index)
    }

    /// Select a scalar command destination without looking up its path.
    pub(crate) fn destination(&self, argument: ArgumentIndex) -> Destination<'a> {
        Destination {
            argument,
            member: None,
            path: self.slots[argument].path,
        }
    }

    /// Saves the first command failure and returns the current result.
    pub fn retain(&self, result: ReactionResult) -> ReactionResult {
        if self.failure.get().is_none() {
            self.failure.set(result.err())
        }
        result
    }
    /// Gives the first command failure priority over the callback result.
    #[cfg(any(feature = "builder", feature = "portable"))]
    pub(crate) fn finish(&self, result: InvocationResult) -> (OutputOutcome, ReactionResult) {
        let report = result.unwrap_or(OutputOutcome::NotReported);
        (report, self.failure.get().map_or(result.map(|_| ()), Err))
    }

    /// Check every positional capability before the adapter borrows any value.
    #[inline(always)]
    pub fn validate(&self, expected: &[Arg]) -> ReactionResult {
        if self.slots.len() != expected.len() {
            return Err("incorrect callback argument count");
        }
        for (arg, slot) in expected.iter().zip(self.slots.values()) {
            if arg.role == Role::Invalid
                || arg.role != slot.role
                || (!arg.path.is_empty() && arg.path != slot.path)
            {
                return Err("incorrect callback argument role or path");
            }
        }
        Ok(())
    }
}
impl<'a, T: 'static> Param<'a> for &'a T {
    type Access = check::Read;
    type Value = T;
    fn arg(path: &'static str, trigger: bool) -> Arg {
        Arg {
            bank: false,
            read_only: false,
            path,
            trigger,
            required: true,
            role: Role::Read,
            payload: TypeId::of::<T>(),
        }
    }
    fn get(f: &'a Frame<'a>, i: ArgumentIndex) -> Result<Self, Error> {
        f.slots[i]
            .value
            .and_then(|v| v.downcast_ref())
            .ok_or("invalid input")
    }
}
/// Permission to publish a value of type `T` to one port during this invocation.
pub struct Out<'a, T> {
    /// Borrows the current invocation and its command sink.
    frame: &'a Frame<'a>,
    /// Selects the slot that supplies the output path.
    i: ArgumentIndex,
    /// Constrains values to the declared output type.
    marker: PhantomData<T>,
}
impl<T: crate::payload::Transfer> Out<'_, T> {
    /// Move the value into a publication request at the current logical tag.
    /// The frame retains a publication failure even if the callback ignores the result.
    ///
    /// Runtime-compiled execution and generated single-Enclave execution use one command slot per accepted write.
    /// Generated routed execution keeps only the last write to each output in the reaction.
    /// That write retains its position relative to other commands.
    /// For consistent capacity use across deployments, call `set` once per output per reaction.
    #[inline(always)]
    pub fn set(&mut self, value: T) -> ReactionResult {
        self.frame.retain(
            self.frame
                .sink
                .publish(self.frame.destination(self.i), &mut Some(value)),
        )
    }
}
#[cfg(feature = "replay")]
impl<T: 'static> Out<'_, T> {
    /// Transfer a hosted replay value without boxing its payload a second time.
    pub(crate) fn set_boxed(&mut self, value: Box<dyn Any + Send + Sync>) -> ReactionResult {
        /// The hosted adapter consumes the original boxed value.
        struct Delivery(Option<Box<dyn Any + Send + Sync>>, TypeId);
        impl Publication for Delivery {
            fn option(&mut self) -> &mut dyn Any {
                &mut self.0
            }
            fn payload(&self) -> TypeId {
                self.1
            }
            fn boxed(&mut self) -> Result<Box<dyn Any + Send + Sync>, Error> {
                self.0.take().ok_or("absent output")
            }
        }
        if !value.is::<T>() {
            return self.frame.retain(Err("wrong delivery type"));
        }
        self.frame.retain(self.frame.sink.publish(
            self.frame.destination(self.i),
            &mut Delivery(Some(value), TypeId::of::<T>()),
        ))
    }
}
impl<'a, T: 'static> Param<'a> for Out<'a, T> {
    type Access = check::Write;
    type Value = T;
    fn arg(path: &'static str, trigger: bool) -> Arg {
        Arg {
            bank: false,
            read_only: false,
            path,
            trigger,
            required: false,
            role: Role::Write,
            payload: TypeId::of::<T>(),
        }
    }
    fn get(frame: &'a Frame<'a>, i: ArgumentIndex) -> Result<Self, Error> {
        Ok(Self {
            frame,
            i,
            marker: PhantomData,
        })
    }
}
/// Convert a reaction's return type into the result expected by the execution adapter.
pub trait ReactionReturn {
    /// Treat `()` as success and preserve an explicit reaction result.
    fn outcome(self) -> ReactionResult;
}
impl ReactionReturn for () {
    fn outcome(self) -> ReactionResult {
        Ok(())
    }
}
impl ReactionReturn for ReactionResult {
    fn outcome(self) -> ReactionResult {
        self
    }
}
/// Resource selection requested by a reaction parameter annotation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Binding {
    /// Infer access from the Rust type and declared resources.
    Infer,
    /// Use `#[trigger(input)]` to activate the reaction when `input` is present. The parameter reads its value or presence.
    Trigger,
    /// Use `#[read(input)]` to read `input` without adding a trigger. Another source must activate the reaction.
    Read,
    /// Use `#[write(output)]` to publish to a local output. Use `#[write(child.input)]` to publish to a direct child input.
    Write,
    /// Use `#[schedule(retry)]` to bind a scheduling parameter to the action named `retry`.
    Schedule,
    /// Use `#[reset(Mode::Active)]` to request a transition that resets the target mode.
    Reset,
    /// Use `#[history(Mode::Active)]` to resume the target mode from its previous state.
    History,
}
impl Arg {
    /// Apply the annotation to the inferred role. Mark incompatible combinations as [`Role::Invalid`].
    pub fn bind(mut self, annotation: Binding) -> Self {
        use Binding::*;
        self.read_only = annotation == Read;
        self.role = match (annotation, self.role) {
            (Infer, r) => r,
            (Trigger | Read, r @ (Role::Read | Role::Presence)) => r,
            (Write, Role::Write) => Role::Write,
            (Schedule, Role::Schedule) => Role::Schedule,
            (Reset, Role::Transition) => Role::Reset,
            (History, Role::Transition) => Role::History,
            _ => Role::Invalid,
        };
        self
    }
}

#[cfg(any(feature = "builder", feature = "portable"))]
impl Role {
    /// Own ports and direct child ports grant opposite access.
    pub(crate) fn allows(self, kind: Kind, child: bool) -> bool {
        if child {
            let role = self;
            return matches!(
                (kind, role),
                (Kind::Output, Role::Read) | (Kind::Input, Role::Write)
            );
        }
        let role = self;
        matches!(
            (kind, role),
            (
                Kind::Timer { .. } | Kind::Once(_) | Kind::Logical(_) | Kind::Physical(_),
                Role::Presence
            ) | (Kind::Input, Role::Read)
                | (Kind::Output, Role::Write)
                | (
                    Kind::Logical(_) | Kind::Physical(_),
                    Role::Read | Role::Schedule
                )
        )
    }
}
#[cfg(any(feature = "builder", feature = "portable"))]
impl Signature<'_> {
    /// Selects the sole read or presence argument unless it requires read-only access.
    pub(crate) fn inferred_trigger(&self) -> Option<usize> {
        let mut reads = self
            .args
            .iter()
            .enumerate()
            .filter(|(_, arg)| matches!(arg.role, Role::Read | Role::Presence));
        let (index, arg) = reads.next()?;
        (!arg.read_only && reads.next().is_none()).then_some(index)
    }
}
