//! Compiled timer and native input images for hosted tests and allocation checks.

use boomerang_runtime_types::image::*;
use tinymap::{IndexSpan, SliceRange, TinyMapRef};

/// Canonical reactor ownership rows for this compiled fixture.
pub static REACTORS: [ReactorImage; 1] = [ReactorImage::new(
    BindingSlotIndex::new(0),
    StateSlotIndex::new(0),
    ScopeIndex::new(0),
    IndexSpan::new(0, 0),
    None,
    None,
)];

/// Action table for the compiled scheduler fixture.
pub static ACTIONS: [ActionImage; 1] = [ActionImage::new(
    ScopeIndex::new(0),
    ActionSlotIndex::new(0),
    ActionTiming::Timer { period_nanos: None },
    SliceRange::new(0, 1),
    None,
)];

/// Reaction table for the compiled scheduler fixture.
pub static REACTIONS: [ReactionImage; 1] = [ReactionImage::new(
    ReactorIndex::new(0),
    ScopeIndex::new(0),
    0,
    BindingSlotIndex::new(1),
    SliceRange::new(0, 0),
    SliceRange::new(0, 0),
    SliceRange::new(0, 0),
    SliceRange::new(0, 0),
)];

/// Scope table for the compiled scheduler fixture.
pub static SCOPES: [ScopeImage; 1] = [ScopeImage::new(
    None,
    ReactorIndex::new(0),
    None,
    SliceRange::new(0, 1),
    SliceRange::new(0, 0),
    SliceRange::new(0, 0),
    SliceRange::new(0, 0),
    SliceRange::new(0, 0),
    SliceRange::new(0, 0),
)];
/// Trigger table for the compiled scheduler fixture.
pub static TRIGGERS: [LevelReactionImage; 1] = [LevelReactionImage::new(0, ReactionIndex::new(0))];
/// Scope-descendant table for the compiled scheduler fixture.
pub static DESCENDANTS: [ScopeIndex; 1] = [ScopeIndex::new(0)];
/// Timer-startup table for the compiled scheduler fixture.
pub static STARTUPS: [TimerStartupImage; 1] =
    [TimerStartupImage::new(ActionIndex::new(0), 50_000_000)];
/// Required-binding table for the compiled scheduler fixture.
pub static REQUIRED_BINDINGS: [RequiredBindingImage; 2] = [
    RequiredBindingImage::new(BindingSlotId::new("astate"), BindingKind::StateInitializer),
    RequiredBindingImage::new(BindingSlotId::new("breaction"), BindingKind::Reaction),
];

/// Enclave image assembled from the compiled scheduler fixture tables.
pub static IMAGE: EnclaveImage<'static> = EnclaveImage {
    enclave_id: EnclaveId::new("enclave"),
    reactors: TinyMapRef::from_slice(&REACTORS),
    actions: TinyMapRef::from_slice(&ACTIONS),
    ports: TinyMapRef::from_slice(&[]),
    reactions: TinyMapRef::from_slice(&REACTIONS),
    modes: TinyMapRef::from_slice(&[]),
    scopes: TinyMapRef::from_slice(&SCOPES),
    reaction_triggers: &TRIGGERS,
    reaction_use_ports: &[],
    reaction_effect_ports: &[],
    reaction_actions: &[],
    reaction_modes: &[],
    scope_descendants: &DESCENDANTS,
    scope_logical_actions: &[],
    scope_timer_startups: &[],
    scope_reset_reactions: &[],
    scope_startup_reactions: &[],
    scope_shutdown_reactions: &[],
    startup_actions: &[],
    timer_startup_actions: &STARTUPS,
    shutdown_reactions: &[],
    shutdown_actions: &[],
    routes: TinyMapRef::from_slice(&[]),
    required_bindings: TinyMapRef::from_slice(&REQUIRED_BINDINGS),
    storage_bounds: &StorageBounds::new(1, 1, 1, 0, 0, 0),
};

/// Declared bounded resources shared by the minimal scheduler scenarios.
pub const CAPACITIES: LocalCapacityImage = LocalCapacityImage {
    events: 8,
    admissions: 2,
    active_invocations: 1,
    commands_per_invocation: 4,
    deferred_operations: 0,
    acknowledgments: 0,
    work_per_turn: 1,
};

/// Default reaction policy without deadlines or deferred operations.
pub const POLICY: ReactionPolicyImage = ReactionPolicyImage {
    priority: 0,
    deadline: None,
    deferred_operations: 0,
};

/// Local scheduling companion over the minimal compiled fixture domains.
pub const LOCAL: LocalScheduleImage<'static> = LocalScheduleImage {
    reactions: TinyMapRef::from_slice(&[POLICY]),
    action_dependants: TinyMapRef::from_slice(&[SliceRange::new(0, 1)]),
    reaction_dependants: TinyMapRef::from_slice(&[SliceRange::new(0, 1)]),
    dependants: &[ReactorIndex::new(0)],
    capacities: CAPACITIES,
};

/// Test binding registry for the timer fixture's state and reaction callbacks.
pub struct Bindings;
impl boomerang_runtime::execution::setup::BindingRegistry for Bindings {
    /// Returns the timer fixture's declared callback kind at the supplied slot.
    fn kind(&self, slot: BindingSlotIndex) -> Option<BindingKind> {
        REQUIRED_BINDINGS
            .get(slot.as_u32() as usize)
            .map(|r| r.kind())
    }
}
/// Returns the purely logical test profile on execution epoch one.
pub fn profile() -> boomerang_runtime::execution::setup::ExecutionProfile {
    boomerang_runtime::execution::setup::ExecutionProfile {
        epoch: boomerang_runtime::time::ExecutionEpoch(1),
        pacing: boomerang_runtime::execution::setup::Pacing::Logical,
        physical_mapping: false,
        allow_execute_late: false,
    }
}

/// Builds the physical-input fixture with no initial timer work.
pub fn native() -> LocalScheduleView<'static> {
    /// Compiled action timing, scope, and trigger declarations for this fixture variant.
    static ACTIONS: [ActionImage; 1] = [ActionImage::new(
        ScopeIndex::new(0),
        ActionSlotIndex::new(0),
        ActionTiming::Standard {
            domain: TimingDomain::Physical,
            min_delay_nanos: 0,
        },
        SliceRange::new(0, 1),
        Some(BindingSlotIndex::new(2)),
    )];
    /// Expected payload binding identities and callback kinds for this fixture.
    static REQUIRED: [RequiredBindingImage; 3] = [
        RequiredBindingImage::new(BindingSlotId::new("astate"), BindingKind::StateInitializer),
        RequiredBindingImage::new(BindingSlotId::new("breaction"), BindingKind::Reaction),
        RequiredBindingImage::new(BindingSlotId::new("cpayload"), BindingKind::Action),
    ];
    let image = EnclaveImageView::new(EnclaveImage {
        actions: TinyMapRef::from_slice(&ACTIONS),
        required_bindings: TinyMapRef::from_slice(&REQUIRED),
        timer_startup_actions: &[],
        ..IMAGE.clone()
    })
    .unwrap();
    LocalScheduleView::new(image, LOCAL).unwrap()
}
/// Test binding registry for state, reaction, and physical action callbacks.
pub struct NativeBindings;
impl boomerang_runtime::execution::setup::BindingRegistry for NativeBindings {
    /// Returns the native fixture's state, reaction, or action callback kind.
    fn kind(&self, slot: BindingSlotIndex) -> Option<BindingKind> {
        match slot.as_u32() {
            0 => Some(BindingKind::StateInitializer),
            1 => Some(BindingKind::Reaction),
            2 => Some(BindingKind::Action),
            _ => None,
        }
    }
}
