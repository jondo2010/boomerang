//! Schema API for compiled deployment tables emitted by `boomerang_codegen`.
//!
//! Generated Rust must use the public records, typed indices, and constructors re-exported by
//! [`crate::image`]. Host lowering assigns table order, ownership spans, relationship ranges, and
//! binding slots. Emitters must preserve these assignments and each index type's domain.
//! Payload implementations bind separately through runtime bindings. Generated artifacts must
//! retain descriptor fingerprint checks, including macro ABI compatibility, alongside their image definitions.
//!
//! Identity text and backing slices must outlive every image that borrows them. Generated static
//! images use string literals and immutable tables. Host-owned images lend their backing storage
//! through borrowed views; their allocations do not become target static storage.
//!
//! Constructors assemble unchecked records. Consumers must validate complete images through the
//! image view APIs before execution. These records define a Rust source API, not a serialized
//! interchange format or a stable binary ABI.
pub use tinymap::{IndexSpan, SliceRange, TinyMapRef};

tinymap::key_type!(pub ReactorIndex);
tinymap::key_type!(pub ActionIndex);
tinymap::key_type!(pub PortIndex);
tinymap::key_type!(pub ReactionIndex);
tinymap::key_type!(pub ModeIndex);
tinymap::key_type!(pub ScopeIndex);
tinymap::key_type!(pub StateSlotIndex);
tinymap::key_type!(pub ActionSlotIndex);
tinymap::key_type!(pub BindingSlotIndex);
tinymap::key_type!(
    /// Dense index of one enclave-local scheduler route half.
    ///
    /// A connection crossing an Enclave boundary is represented by separate outbound and inbound
    /// route records in the participating Enclave images. This domain is therefore not
    /// interchangeable with [`crate::image::RtiRouteIndex`], which identifies one deployment-wide
    /// cross-Federate hop in a central RTI image.
    pub RouteIndex
);
tinymap::key_type!(pub FederateIndex);
tinymap::key_type!(pub EnclaveIndex);

/// Defines a distinct identity type that borrows its text.
macro_rules! borrowed_id {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name<'a>(&'a str);

        impl<'a> $name<'a> {
            /// Creates an unchecked borrowed identity.
            pub const fn new(value: &'a str) -> Self {
                Self(value)
            }

            /// Returns the identity text.
            pub const fn as_str(self) -> &'a str {
                self.0
            }
        }
    };
}

borrowed_id!(EnclaveId, "A stable borrowed Enclave identity.");
borrowed_id!(FederateId, "A stable borrowed Federate identity.");
borrowed_id!(TargetId, "A stable borrowed compilation-target identity.");
borrowed_id!(
    RuntimeBackendId,
    "A stable borrowed runtime-backend identity."
);
borrowed_id!(BoundaryId, "A stable borrowed scheduler-boundary identity.");
borrowed_id!(
    BindingSlotId,
    "A stable borrowed implementation-binding identity."
);

/// A Federate and the contiguous Enclave images it owns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FederateImage<'a> {
    /// Stable Federate identity.
    id: FederateId<'a>,
    /// Selected compilation-target identity.
    target: TargetId<'a>,
    /// Selected runtime-backend identity.
    runtime: RuntimeBackendId<'a>,
    /// Deployment-wide dense Enclave span owned by this Federate.
    enclaves: IndexSpan<EnclaveIndex>,
}

impl<'a> FederateImage<'a> {
    /// Creates an unchecked Federate record.
    pub const fn new(
        id: FederateId<'a>,
        target: TargetId<'a>,
        runtime: RuntimeBackendId<'a>,
        enclaves: IndexSpan<EnclaveIndex>,
    ) -> Self {
        Self {
            id,
            target,
            runtime,
            enclaves,
        }
    }

    /// Returns the stable Federate identity.
    pub const fn id(&self) -> FederateId<'a> {
        self.id
    }

    /// Returns the compilation-target identity.
    pub const fn target(&self) -> TargetId<'a> {
        self.target
    }

    /// Returns the runtime-backend identity.
    pub const fn runtime(&self) -> RuntimeBackendId<'a> {
        self.runtime
    }

    /// Returns the range of owned Enclave images.
    pub const fn enclaves(&self) -> IndexSpan<EnclaveIndex> {
        self.enclaves
    }
}

/// A backend-neutral cross-Federate boundary edge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FederationEdgeImage<'a> {
    /// Stable identity shared by the route endpoints.
    boundary: BoundaryId<'a>,
    /// Federate that sends the value.
    source: FederateIndex,
    /// Federate that receives the value.
    target: FederateIndex,
    /// Boundary delay in nanoseconds.
    delay_nanos: u64,
}

impl<'a> FederationEdgeImage<'a> {
    /// Creates an unchecked federation edge.
    pub const fn new(
        boundary: BoundaryId<'a>,
        source: FederateIndex,
        target: FederateIndex,
        delay_nanos: u64,
    ) -> Self {
        Self {
            boundary,
            source,
            target,
            delay_nanos,
        }
    }

    /// Returns the stable boundary identity.
    pub const fn boundary(&self) -> BoundaryId<'a> {
        self.boundary
    }

    /// Returns the source Federate.
    pub const fn source(&self) -> FederateIndex {
        self.source
    }

    /// Returns the target Federate.
    pub const fn target(&self) -> FederateIndex {
        self.target
    }

    /// Returns the logical delay in nanoseconds.
    pub const fn delay_nanos(&self) -> u64 {
        self.delay_nanos
    }
}

/// Backend-neutral immutable federation membership and edges.
#[derive(Clone, Debug)]
pub struct GlobalFederationImage<'a> {
    /// Federates participating in canonical stable-identity order.
    pub members: &'a [FederateIndex],
    /// Canonically ordered cross-Federate boundary edges.
    pub edges: &'a [FederationEdgeImage<'a>],
}

impl<'a> GlobalFederationImage<'a> {
    /// Creates an unchecked global federation image.
    pub const fn new(members: &'a [FederateIndex], edges: &'a [FederationEdgeImage<'a>]) -> Self {
        Self { members, edges }
    }
}

/// Selected immutable logical-time coordination projection.
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(clippy::large_enum_variant, reason = "zero-allocation image schema")]
pub enum CoordinationProjection<'a> {
    /// No distributed coordinator is required.
    Local,
    /// A generated central RTI consumes the enclosed dense immutable image.
    CentralRti(super::RtiImage<'a>),
}

/// An unchecked aggregate of one complete compiled deployment.
#[derive(Clone, Debug)]
pub struct CompiledDeploymentImage<'a> {
    /// Backend-neutral global federation structure.
    pub federation: GlobalFederationImage<'a>,
    /// Dense Federate ownership records.
    pub federates: TinyMapRef<'a, FederateIndex, FederateImage<'a>>,
    /// Federate-grouped Enclave scheduler images.
    pub enclaves: TinyMapRef<'a, EnclaveIndex, EnclaveImage<'a>>,
    /// Selected backend-specific coordination projection.
    pub coordination: CoordinationProjection<'a>,
}

/// An immutable reactor scheduler record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReactorImage {
    /// Required binding that initializes this reactor's state.
    state_binding: BindingSlotIndex,
    /// Dense mutable-state storage slot.
    state_slot: StateSlotIndex,
    /// Root execution scope owned by this reactor.
    root_scope: ScopeIndex,
    /// Contiguous dense mode span allocated for this reactor.
    modes: IndexSpan<ModeIndex>,
    /// Initially active mode, when the reactor is modal.
    initial_mode: Option<ModeIndex>,
    /// Static reactor-bank position, when banked.
    bank: Option<BankInfoImage>,
}

impl ReactorImage {
    /// Creates an unchecked reactor record.
    pub const fn new(
        state_binding: BindingSlotIndex,
        state_slot: StateSlotIndex,
        root_scope: ScopeIndex,
        modes: IndexSpan<ModeIndex>,
        initial_mode: Option<ModeIndex>,
        bank: Option<BankInfoImage>,
    ) -> Self {
        Self {
            state_binding,
            state_slot,
            root_scope,
            modes,
            initial_mode,
            bank,
        }
    }

    /// Returns the required state-initializer binding slot.
    pub const fn state_binding(&self) -> BindingSlotIndex {
        self.state_binding
    }

    /// Returns the dense mutable-state slot.
    pub const fn state_slot(&self) -> StateSlotIndex {
        self.state_slot
    }

    /// Returns the reactor's root scope.
    pub const fn root_scope(&self) -> ScopeIndex {
        self.root_scope
    }

    /// Returns the reactor's canonical mode range.
    pub const fn modes(&self) -> IndexSpan<ModeIndex> {
        self.modes
    }

    /// Returns the initially active mode, if any.
    pub const fn initial_mode(&self) -> Option<ModeIndex> {
        self.initial_mode
    }

    /// Returns the reactor's bank position, if it belongs to a bank.
    pub const fn bank(&self) -> Option<BankInfoImage> {
        self.bank
    }
}

/// A reactor's position in a statically sized bank.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BankInfoImage {
    /// Zero-based position of this reactor in the bank.
    index: u32,
    /// Number of reactors in the bank.
    total: u32,
}

impl BankInfoImage {
    /// Creates unchecked reactor-bank metadata.
    pub const fn new(index: u32, total: u32) -> Self {
        Self { index, total }
    }

    /// Returns the zero-based reactor index within the bank.
    pub const fn index(self) -> u32 {
        self.index
    }

    /// Returns the number of reactors in the bank.
    pub const fn total(self) -> u32 {
        self.total
    }
}

/// The clock domain used to interpret an action or route delay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimingDomain {
    /// Interpret the delay against logical time.
    Logical,
    /// Interpret the delay against physical time.
    Physical,
}

/// Immutable scheduling semantics for an action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActionTiming {
    /// A user-scheduled action with a canonical minimum delay.
    Standard {
        /// Clock domain used to schedule the action.
        domain: TimingDomain,
        /// Minimum scheduling delay in nanoseconds.
        min_delay_nanos: u64,
    },
    /// A logical timer with an optional repetition period.
    Timer {
        /// Repetition period in nanoseconds, or `None` for a one-shot timer.
        period_nanos: Option<u64>,
    },
    /// The internal action supplying a shutdown reaction's unit value.
    Shutdown,
}

/// An immutable action scheduler record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionImage {
    /// Stable payload binding for a standard action, or `None` for executor-owned actions.
    binding: Option<BindingSlotIndex>,
    /// Static execution scope containing the action.
    scope: ScopeIndex,
    /// Dense mutable action-storage slot.
    storage_slot: ActionSlotIndex,
    /// Immutable scheduling semantics.
    timing: ActionTiming,
    /// Range of reactions triggered by this action.
    triggers: SliceRange<LevelReactionImage>,
}

impl ActionImage {
    /// Creates an unchecked action record.
    pub const fn new(
        scope: ScopeIndex,
        storage_slot: ActionSlotIndex,
        timing: ActionTiming,
        triggers: SliceRange<LevelReactionImage>,
        binding: Option<BindingSlotIndex>,
    ) -> Self {
        Self {
            binding,
            scope,
            storage_slot,
            timing,
            triggers,
        }
    }

    /// Returns the standard action's stable payload binding.
    pub const fn binding(&self) -> Option<BindingSlotIndex> {
        self.binding
    }

    /// Returns the action's static scope.
    pub const fn scope(&self) -> ScopeIndex {
        self.scope
    }

    /// Returns the dense action-storage slot.
    pub const fn storage_slot(&self) -> ActionSlotIndex {
        self.storage_slot
    }

    /// Returns the action's immutable scheduling semantics.
    pub const fn timing(&self) -> &ActionTiming {
        &self.timing
    }

    /// Returns the action's flattened trigger range.
    pub const fn triggers(&self) -> SliceRange<LevelReactionImage> {
        self.triggers
    }
}

/// An immutable port scheduler record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortImage {
    /// Stable payload binding used to construct this port.
    binding: BindingSlotIndex,
    /// Static execution scope containing the port.
    scope: ScopeIndex,
    /// Range of reactions triggered by this port.
    triggers: SliceRange<LevelReactionImage>,
}

impl PortImage {
    /// Creates an unchecked port record.
    pub const fn new(
        scope: ScopeIndex,
        triggers: SliceRange<LevelReactionImage>,
        binding: BindingSlotIndex,
    ) -> Self {
        Self {
            binding,
            scope,
            triggers,
        }
    }

    /// Returns the port's stable payload binding.
    pub const fn binding(&self) -> BindingSlotIndex {
        self.binding
    }

    /// Returns the port's static scope.
    pub const fn scope(&self) -> ScopeIndex {
        self.scope
    }

    /// Returns the port's flattened trigger range.
    pub const fn triggers(&self) -> SliceRange<LevelReactionImage> {
        self.triggers
    }
}

/// The acceptance event that a driver promises to report.
/// The numeric codes form part of the deployment fingerprint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum CommitmentPoint {
    /// The driver defines the event outside the deployment schema.
    DriverDefined = 1,
    /// The device queue accepted the command.
    QueueAcceptance = 2,
    /// The DMA engine accepted the transfer.
    DmaSubmission = 3,
    /// The driver completed the register write.
    RegisterWrite = 4,
    /// The device or simulator applied the command.
    Application = 5,
}

/// An external callback always requires physical release, even without supervision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectContract {
    /// The callback reports its return without claiming driver acceptance.
    Unsupervised,
    /// The driver reports an outcome at the specified commitment point.
    Supervised(CommitmentPoint),
}

/// An immutable reaction scheduler record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReactionImage {
    /// Declared external-effect callback.
    effect: Option<EffectContract>,
    /// Dense reactor that owns the reaction.
    reactor: ReactorIndex,
    /// Static execution scope containing the reaction.
    scope: ScopeIndex,
    /// Precomputed dependency level within the scope.
    dependency_level: u32,
    /// Required callback binding.
    binding: BindingSlotIndex,
    /// Ordered immutable input ports.
    use_ports: SliceRange<PortIndex>,
    /// Ordered mutable output ports.
    effect_ports: SliceRange<PortIndex>,
    /// Ordered mutable action effects.
    actions: SliceRange<ActionIndex>,
    /// Modes in which the reaction is enabled.
    enabled_modes: SliceRange<ModeIndex>,
    /// Canonical transition effect supplied to the owned compiled reaction adapter.
    mode_effect: Option<super::ModeEffectImage>,
}

impl ReactionImage {
    /// Creates an unchecked reaction record.
    #[allow(clippy::too_many_arguments)]
    pub const fn new(
        reactor: ReactorIndex,
        scope: ScopeIndex,
        dependency_level: u32,
        binding: BindingSlotIndex,
        use_ports: SliceRange<PortIndex>,
        effect_ports: SliceRange<PortIndex>,
        actions: SliceRange<ActionIndex>,
        enabled_modes: SliceRange<ModeIndex>,
    ) -> Self {
        Self {
            reactor,
            scope,
            dependency_level,
            binding,
            use_ports,
            effect_ports,
            actions,
            enabled_modes,
            mode_effect: None,
            effect: None,
        }
    }

    /// Declares whether the callback performs an external effect.
    pub const fn with_external_effect(mut self, external_effect: bool) -> Self {
        self.effect = if external_effect {
            Some(EffectContract::Supervised(CommitmentPoint::DriverDefined))
        } else {
            None
        };
        self
    }

    /// Return the promised acceptance event, if this reaction supervises a driver.
    pub const fn commitment(&self) -> Option<CommitmentPoint> {
        match self.effect {
            Some(EffectContract::Supervised(point)) => Some(point),
            _ => None,
        }
    }

    /// Return the external operation contract, or None for an ordinary callback.
    pub const fn effect_contract(&self) -> Option<EffectContract> {
        self.effect
    }

    /// Set the external operation contract.
    pub const fn with_effect_contract(mut self, effect: Option<EffectContract>) -> Self {
        self.effect = effect;
        self
    }

    /// Returns whether the callback declares an external effect.
    pub const fn external_effect(&self) -> bool {
        self.effect.is_some()
    }

    /// Attaches the reaction's canonical compiled mode transition effect.
    pub const fn with_mode_effect(mut self, mode_effect: super::ModeEffectImage) -> Self {
        self.mode_effect = Some(mode_effect);
        self
    }

    /// Returns the owning reactor.
    pub const fn reactor(&self) -> ReactorIndex {
        self.reactor
    }

    /// Returns the static execution scope.
    pub const fn scope(&self) -> ScopeIndex {
        self.scope
    }

    /// Returns the precomputed dependency level.
    pub const fn dependency_level(&self) -> u32 {
        self.dependency_level
    }

    /// Returns the required reaction binding slot.
    pub const fn binding(&self) -> BindingSlotIndex {
        self.binding
    }

    /// Returns the ordered use-port range.
    pub const fn use_ports(&self) -> SliceRange<PortIndex> {
        self.use_ports
    }

    /// Returns the ordered effect-port range.
    pub const fn effect_ports(&self) -> SliceRange<PortIndex> {
        self.effect_ports
    }

    /// Returns the ordered action-reference range.
    pub const fn actions(&self) -> SliceRange<ActionIndex> {
        self.actions
    }

    /// Returns the enabled-mode range.
    pub const fn enabled_modes(&self) -> SliceRange<ModeIndex> {
        self.enabled_modes
    }

    /// Returns the canonical compiled mode transition effect, if declared.
    pub const fn mode_effect(&self) -> Option<super::ModeEffectImage> {
        self.mode_effect
    }
}

/// An immutable mode scheduler record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModeImage {
    /// Reactor that owns the mode.
    reactor: ReactorIndex,
    /// Scope that the mode controls.
    scope: ScopeIndex,
}

impl ModeImage {
    /// Creates an unchecked mode record.
    pub const fn new(reactor: ReactorIndex, scope: ScopeIndex) -> Self {
        Self { reactor, scope }
    }

    /// Returns the owning reactor.
    pub const fn reactor(self) -> ReactorIndex {
        self.reactor
    }

    /// Returns the mode's execution scope.
    pub const fn scope(self) -> ScopeIndex {
        self.scope
    }
}

/// An immutable execution-scope scheduler record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopeImage {
    /// Parent execution scope, or `None` for a reactor root.
    parent: Option<ScopeIndex>,
    /// Dense reactor that owns the scope.
    reactor: ReactorIndex,
    /// Dense mode represented by this scope, when nested.
    mode: Option<ModeIndex>,
    /// Packed transitive descendants in canonical order.
    descendants: SliceRange<ScopeIndex>,
    /// Packed logical actions contained by this scope.
    logical_actions: SliceRange<ActionIndex>,
    /// Packed timer startup records contained by this scope.
    timer_startups: SliceRange<TimerStartupImage>,
    /// Packed reset reactions contained by this scope.
    reset_reactions: SliceRange<LevelReactionImage>,
    /// Packed startup reactions contained by this scope.
    startup_reactions: SliceRange<LifecycleReactionImage>,
    /// Packed shutdown reactions contained by this scope.
    shutdown_reactions: SliceRange<LifecycleReactionImage>,
}

impl ScopeImage {
    /// Creates an unchecked scope record.
    #[allow(clippy::too_many_arguments)]
    pub const fn new(
        parent: Option<ScopeIndex>,
        reactor: ReactorIndex,
        mode: Option<ModeIndex>,
        descendants: SliceRange<ScopeIndex>,
        logical_actions: SliceRange<ActionIndex>,
        timer_startups: SliceRange<TimerStartupImage>,
        reset_reactions: SliceRange<LevelReactionImage>,
        startup_reactions: SliceRange<LifecycleReactionImage>,
        shutdown_reactions: SliceRange<LifecycleReactionImage>,
    ) -> Self {
        Self {
            parent,
            reactor,
            mode,
            descendants,
            logical_actions,
            timer_startups,
            reset_reactions,
            startup_reactions,
            shutdown_reactions,
        }
    }

    /// Returns the parent scope, if any.
    pub const fn parent(&self) -> Option<ScopeIndex> {
        self.parent
    }

    /// Returns the owning reactor.
    pub const fn reactor(&self) -> ReactorIndex {
        self.reactor
    }

    /// Returns the owning mode for a mode scope.
    pub const fn mode(&self) -> Option<ModeIndex> {
        self.mode
    }

    /// Returns the precomputed descendant range.
    pub const fn descendants(&self) -> SliceRange<ScopeIndex> {
        self.descendants
    }

    /// Returns the precomputed logical-action range.
    pub const fn logical_actions(&self) -> SliceRange<ActionIndex> {
        self.logical_actions
    }

    /// Returns the precomputed timer-startup range.
    pub const fn timer_startups(&self) -> SliceRange<TimerStartupImage> {
        self.timer_startups
    }

    /// Returns the precomputed reset-reaction range.
    pub const fn reset_reactions(&self) -> SliceRange<LevelReactionImage> {
        self.reset_reactions
    }

    /// Returns the precomputed startup-reaction range.
    pub const fn startup_reactions(&self) -> SliceRange<LifecycleReactionImage> {
        self.startup_reactions
    }

    /// Returns the precomputed shutdown-reaction range.
    pub const fn shutdown_reactions(&self) -> SliceRange<LifecycleReactionImage> {
        self.shutdown_reactions
    }
}

/// A reaction reference paired with its precomputed dependency level.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct LevelReactionImage {
    /// Dependency level that determines execution order.
    level: u32,
    /// Reaction key that breaks ties within a level.
    reaction: ReactionIndex,
}

impl LevelReactionImage {
    /// Creates a leveled reaction reference.
    pub const fn new(level: u32, reaction: ReactionIndex) -> Self {
        Self { level, reaction }
    }

    /// Returns the dependency level.
    pub const fn level(self) -> u32 {
        self.level
    }

    /// Returns the referenced reaction.
    pub const fn reaction(self) -> ReactionIndex {
        self.reaction
    }

    /// Compares both the dependency level and reaction key in a const context.
    pub(crate) const fn const_eq(self, other: Self) -> bool {
        self.level == other.level && self.reaction.const_eq(other.reaction)
    }

    /// Orders by dependency level, breaking ties by reaction key, in a const context.
    pub(crate) const fn const_cmp(self, other: Self) -> core::cmp::Ordering {
        if self.level < other.level {
            core::cmp::Ordering::Less
        } else if self.level > other.level {
            core::cmp::Ordering::Greater
        } else {
            self.reaction.const_cmp(other.reaction)
        }
    }
}

/// A precomputed timer or lifecycle action startup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimerStartupImage {
    /// Action that the scheduler starts.
    action: ActionIndex,
    /// Logical delay from startup in nanoseconds.
    logical_delay_nanos: u64,
}

impl TimerStartupImage {
    /// Creates a timer startup entry.
    pub const fn new(action: ActionIndex, logical_delay_nanos: u64) -> Self {
        Self {
            action,
            logical_delay_nanos,
        }
    }

    /// Returns the action to schedule.
    pub const fn action(self) -> ActionIndex {
        self.action
    }

    /// Returns the logical delay in nanoseconds.
    pub const fn logical_delay_nanos(self) -> u64 {
        self.logical_delay_nanos
    }
}

/// A precomputed lifecycle reaction and its unit-valued trigger action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LifecycleReactionImage {
    /// Lifecycle callback and its dependency level.
    reaction: LevelReactionImage,
    /// Unit-valued action that triggers the callback.
    action: ActionIndex,
}

impl LifecycleReactionImage {
    /// Creates a lifecycle reaction entry.
    pub const fn new(reaction: LevelReactionImage, action: ActionIndex) -> Self {
        Self { reaction, action }
    }

    /// Returns the leveled reaction reference.
    pub const fn reaction(self) -> LevelReactionImage {
        self.reaction
    }

    /// Returns the lifecycle trigger action.
    pub const fn action(self) -> ActionIndex {
        self.action
    }
}

/// The local direction of a scheduler boundary route.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteDirection {
    /// The route admits events through a local port.
    Inbound,
    /// The route emits events from a local port.
    Outbound,
}

/// A borrowed scheduler-boundary route image.
pub type RouteImage<'a> = RouteRecord<BoundaryId<'a>>;

/// An immutable scheduler-boundary route without transport state.
///
/// `B` selects identity storage. Host compilers retain validated structured identities.
/// Runtime images borrow canonical text through the corresponding image alias.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouteRecord<B> {
    /// Stable identity of this scheduler boundary.
    boundary: B,
    /// Dense Enclave-local port attached to this boundary.
    local_port: PortIndex,
    /// Whether events enter or leave through the local port.
    direction: RouteDirection,
    /// Clock domain used to interpret the route delay.
    timing_domain: TimingDomain,
    /// Route delay in nanoseconds.
    delay_nanos: u64,
}

impl<B> RouteRecord<B> {
    /// Returns the stored boundary identity without a storage conversion.
    pub const fn boundary_identity(&self) -> &B {
        &self.boundary
    }

    /// Replaces the boundary identity without changing route coordinates or policies.
    pub fn with_boundary<C>(&self, boundary: C) -> RouteRecord<C> {
        RouteRecord {
            boundary,
            local_port: self.local_port,
            direction: self.direction,
            timing_domain: self.timing_domain,
            delay_nanos: self.delay_nanos,
        }
    }

    /// Creates an unchecked route record.
    pub const fn new(
        boundary: B,
        local_port: PortIndex,
        direction: RouteDirection,
        timing_domain: TimingDomain,
        delay_nanos: u64,
    ) -> Self {
        Self {
            boundary,
            local_port,
            direction,
            timing_domain,
            delay_nanos,
        }
    }

    /// Returns the local dense port identity.
    pub const fn local_port(&self) -> PortIndex {
        self.local_port
    }

    /// Returns the route direction.
    pub const fn direction(&self) -> RouteDirection {
        self.direction
    }

    /// Returns the clock domain used to interpret the route delay.
    pub const fn timing_domain(&self) -> TimingDomain {
        self.timing_domain
    }

    /// Returns the route delay in nanoseconds.
    pub const fn delay_nanos(&self) -> u64 {
        self.delay_nanos
    }
}

impl<'a> RouteImage<'a> {
    /// Returns the borrowed boundary identity.
    pub const fn boundary(&self) -> BoundaryId<'a> {
        self.boundary
    }
}

/// The implementation contract required at a binding slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindingKind {
    /// A reactor-state initializer is required.
    StateInitializer,
    /// A reaction implementation is required.
    Reaction,
    /// A port payload type is required.
    Port,
    /// An action payload type is required.
    Action,
}

/// A required stable implementation-binding slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RequiredBindingImage<'a> {
    /// Stable identity of the implementation slot.
    id: BindingSlotId<'a>,
    /// Category of implementation that the binding must supply.
    kind: BindingKind,
}

impl<'a> RequiredBindingImage<'a> {
    /// Creates an unchecked required-binding record.
    pub const fn new(id: BindingSlotId<'a>, kind: BindingKind) -> Self {
        Self { id, kind }
    }

    /// Returns the binding identity.
    pub const fn id(self) -> BindingSlotId<'a> {
        self.id
    }

    /// Returns the required implementation kind.
    pub const fn kind(self) -> BindingKind {
        self.kind
    }
}

/// Fixed mutable-storage and scheduler-workspace bounds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StorageBounds {
    /// Maximum number of reactor state slots.
    state_slots: u32,
    /// Maximum number of action slots.
    action_slots: u32,
    /// Maximum number of queued events.
    event_capacity: u32,
    /// Byte budget for payload storage.
    payload_bytes: u64,
    /// Byte budget for mutable state.
    state_bytes: u64,
    /// Byte budget for temporary scheduler workspace.
    scratch_bytes: u64,
}

impl StorageBounds {
    /// Creates slot, queue, payload, state, and scratch bounds.
    pub const fn new(
        state_slots: u32,
        action_slots: u32,
        event_capacity: u32,
        payload_bytes: u64,
        state_bytes: u64,
        scratch_bytes: u64,
    ) -> Self {
        Self {
            state_slots,
            action_slots,
            event_capacity,
            payload_bytes,
            state_bytes,
            scratch_bytes,
        }
    }

    /// Returns the state-slot bound.
    pub const fn state_slots(&self) -> u32 {
        self.state_slots
    }

    /// Returns the action-slot bound.
    pub const fn action_slots(&self) -> u32 {
        self.action_slots
    }

    /// Returns the event-queue capacity.
    pub const fn event_capacity(&self) -> u32 {
        self.event_capacity
    }

    /// Returns the payload-storage bound in bytes.
    pub const fn payload_bytes(&self) -> u64 {
        self.payload_bytes
    }

    /// Returns the reactor-state storage bound in bytes.
    pub const fn state_bytes(&self) -> u64 {
        self.state_bytes
    }

    /// Returns the scheduler scratch-storage bound in bytes.
    pub const fn scratch_bytes(&self) -> u64 {
        self.scratch_bytes
    }
}

/// An unchecked aggregate of borrowed immutable scheduler tables.
#[derive(Clone, Debug)]
pub struct EnclaveImage<'a> {
    /// Stable Enclave identity.
    pub enclave_id: EnclaveId<'a>,
    /// Dense reactor records.
    pub reactors: TinyMapRef<'a, ReactorIndex, ReactorImage>,
    /// Dense action records.
    pub actions: TinyMapRef<'a, ActionIndex, ActionImage>,
    /// Dense port records; each key is also its storage identity.
    pub ports: TinyMapRef<'a, PortIndex, PortImage>,
    /// Dense reaction records.
    pub reactions: TinyMapRef<'a, ReactionIndex, ReactionImage>,
    /// Dense mode records.
    pub modes: TinyMapRef<'a, ModeIndex, ModeImage>,
    /// Dense execution-scope records.
    pub scopes: TinyMapRef<'a, ScopeIndex, ScopeImage>,
    /// Flattened action and port trigger entries.
    pub reaction_triggers: &'a [LevelReactionImage],
    /// Flattened ordered reaction use ports.
    pub reaction_use_ports: &'a [PortIndex],
    /// Flattened ordered reaction effect ports.
    pub reaction_effect_ports: &'a [PortIndex],
    /// Flattened ordered reaction actions.
    pub reaction_actions: &'a [ActionIndex],
    /// Flattened reaction mode filters.
    pub reaction_modes: &'a [ModeIndex],
    /// Flattened precomputed scope descendants.
    pub scope_descendants: &'a [ScopeIndex],
    /// Flattened precomputed logical actions.
    pub scope_logical_actions: &'a [ActionIndex],
    /// Flattened precomputed scope timer startups.
    pub scope_timer_startups: &'a [TimerStartupImage],
    /// Flattened precomputed scope reset reactions.
    pub scope_reset_reactions: &'a [LevelReactionImage],
    /// Flattened precomputed scope startup reactions.
    pub scope_startup_reactions: &'a [LifecycleReactionImage],
    /// Flattened precomputed scope shutdown reactions.
    pub scope_shutdown_reactions: &'a [LifecycleReactionImage],
    /// Global startup action entries.
    pub startup_actions: &'a [TimerStartupImage],
    /// Global timer startup entries.
    pub timer_startup_actions: &'a [TimerStartupImage],
    /// Global shutdown reaction entries.
    pub shutdown_reactions: &'a [LifecycleReactionImage],
    /// Unique actions populated before global shutdown reactions execute.
    pub shutdown_actions: &'a [ActionIndex],
    /// Dense scheduler-boundary routes.
    pub routes: TinyMapRef<'a, RouteIndex, RouteImage<'a>>,
    /// Dense required implementation bindings.
    pub required_bindings: TinyMapRef<'a, BindingSlotIndex, RequiredBindingImage<'a>>,
    /// Fixed mutable-storage and workspace bounds.
    pub storage_bounds: &'a StorageBounds,
}
