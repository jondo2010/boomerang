//! Compiled modal relationships used to exercise history and reset through the real machine.
//!
//! The fixtures declare scope ancestry, startup reactions, timers, and affected-reactor projections explicitly.
//! Modal tests compare retained payload ownership and expected traces for inline and borrowed scheduler storage.
use boomerang_runtime_types::image::*;
use tinymap::{IndexSpan, SliceRange, TinyMapRef};
/// Canonical reactor ownership rows for this compiled fixture.
static REACTORS: [ReactorImage; 1] = [ReactorImage::new(
    BindingSlotIndex::new(0),
    StateSlotIndex::new(0),
    ScopeIndex::new(0),
    IndexSpan::new(0, 2),
    Some(ModeIndex::new(0)),
    None,
)];
/// Declared mode identities and their execution scopes.
static MODES: [ModeImage; 2] = [
    ModeImage::new(ReactorIndex::new(0), ScopeIndex::new(1)),
    ModeImage::new(ReactorIndex::new(0), ScopeIndex::new(2)),
];
/// Compiled action timing, scope, and trigger declarations for this fixture variant.
static ACTIONS: [ActionImage; 3] = [
    ActionImage::new(
        ScopeIndex::new(0),
        ActionSlotIndex::new(0),
        ActionTiming::Standard {
            domain: TimingDomain::Physical,
            min_delay_nanos: 0,
        },
        SliceRange::new(0, 1),
        Some(BindingSlotIndex::new(4)),
    ),
    ActionImage::new(
        ScopeIndex::new(0),
        ActionSlotIndex::new(1),
        ActionTiming::Standard {
            domain: TimingDomain::Physical,
            min_delay_nanos: 0,
        },
        SliceRange::new(1, 1),
        Some(BindingSlotIndex::new(4)),
    ),
    ActionImage::new(
        ScopeIndex::new(1),
        ActionSlotIndex::new(2),
        ActionTiming::Standard {
            domain: TimingDomain::Logical,
            min_delay_nanos: 0,
        },
        SliceRange::new(2, 1),
        Some(BindingSlotIndex::new(4)),
    ),
];
/// Creates the modal fixture's reactions with the selected return transition kind.
const fn reactions(transition: TransitionKind) -> [ReactionImage; 3] {
    [
        ReactionImage::new(
            ReactorIndex::new(0),
            ScopeIndex::new(0),
            0,
            BindingSlotIndex::new(1),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
        )
        .with_mode_effect(ModeEffectImage {
            target: ModeIndex::new(1),
            transition: TransitionKind::History,
        }),
        ReactionImage::new(
            ReactorIndex::new(0),
            ScopeIndex::new(0),
            0,
            BindingSlotIndex::new(2),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
        )
        .with_mode_effect(ModeEffectImage {
            target: ModeIndex::new(0),
            transition,
        }),
        ReactionImage::new(
            ReactorIndex::new(0),
            ScopeIndex::new(1),
            0,
            BindingSlotIndex::new(3),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 1),
        )
        .with_external_effect(true),
    ]
}
/// Reaction declarations for resumption with retained history.
static HISTORY_REACTIONS: [ReactionImage; 3] = reactions(TransitionKind::History);
/// Reaction declarations for reset and restarted modal work.
static RESET_REACTIONS: [ReactionImage; 3] = reactions(TransitionKind::Reset);
/// Compiled scope hierarchy, membership, and lifecycle ranges.
static SCOPES: [ScopeImage; 3] = [
    ScopeImage::new(
        None,
        ReactorIndex::new(0),
        None,
        SliceRange::new(0, 3),
        SliceRange::new(0, 1),
        SliceRange::new(0, 0),
        SliceRange::new(0, 1),
        SliceRange::new(0, 0),
        SliceRange::new(0, 0),
    ),
    ScopeImage::new(
        Some(ScopeIndex::new(0)),
        ReactorIndex::new(0),
        Some(ModeIndex::new(0)),
        SliceRange::new(3, 1),
        SliceRange::new(1, 1),
        SliceRange::new(0, 0),
        SliceRange::new(1, 1),
        SliceRange::new(0, 0),
        SliceRange::new(0, 0),
    ),
    ScopeImage::new(
        Some(ScopeIndex::new(0)),
        ReactorIndex::new(0),
        Some(ModeIndex::new(1)),
        SliceRange::new(4, 1),
        SliceRange::new(2, 0),
        SliceRange::new(0, 0),
        SliceRange::new(2, 0),
        SliceRange::new(0, 0),
        SliceRange::new(0, 0),
    ),
];
/// Compiled dependency-level and reaction destinations for action delivery.
static TRIGGERS: [LevelReactionImage; 3] = [
    LevelReactionImage::new(0, ReactionIndex::new(0)),
    LevelReactionImage::new(0, ReactionIndex::new(1)),
    LevelReactionImage::new(0, ReactionIndex::new(2)),
];
/// Flattened scope membership used by modal subtree checks.
static DESCENDANTS: [ScopeIndex; 5] = [
    ScopeIndex::new(0),
    ScopeIndex::new(1),
    ScopeIndex::new(2),
    ScopeIndex::new(1),
    ScopeIndex::new(2),
];
/// Expected payload binding identities and callback kinds for this fixture.
static REQUIRED: [RequiredBindingImage; 5] = [
    RequiredBindingImage::new(BindingSlotId::new("a-state"), BindingKind::StateInitializer),
    RequiredBindingImage::new(BindingSlotId::new("b-deactivate"), BindingKind::Reaction),
    RequiredBindingImage::new(BindingSlotId::new("c-activate"), BindingKind::Reaction),
    RequiredBindingImage::new(BindingSlotId::new("d-effect"), BindingKind::Reaction),
    RequiredBindingImage::new(BindingSlotId::new("e-unit"), BindingKind::Action),
];

/// Builds the shared history or reset descriptor without execution helpers.
pub fn modal(transition: TransitionKind) -> EnclaveImage<'static> {
    /// Mode filter that limits the fixture's reaction to its declared mode.
    static FILTER: [ModeIndex; 1] = [ModeIndex::new(0)];
    /// Logical actions owned by the corresponding modal scope ranges.
    static LOGICAL: [ActionIndex; 2] = [ActionIndex::new(2), ActionIndex::new(2)];
    /// Declared reset reactions activated by the selected modal transition.
    static RESETS: [LevelReactionImage; 2] = [
        LevelReactionImage::new(0, ReactionIndex::new(2)),
        LevelReactionImage::new(0, ReactionIndex::new(2)),
    ];
    /// Concrete storage-slot bounds required by this fixture descriptor.
    const BOUNDS: StorageBounds = StorageBounds::new(1, 3, 8, 0, 0, 0);
    EnclaveImage {
        reactors: TinyMapRef::from_slice(&REACTORS),
        actions: TinyMapRef::from_slice(&ACTIONS),
        reactions: TinyMapRef::from_slice(match transition {
            TransitionKind::History => &HISTORY_REACTIONS,
            TransitionKind::Reset => &RESET_REACTIONS,
        }),
        modes: TinyMapRef::from_slice(&MODES),
        scopes: TinyMapRef::from_slice(&SCOPES),
        reaction_triggers: &TRIGGERS,
        reaction_modes: &FILTER,
        scope_descendants: &DESCENDANTS,
        scope_logical_actions: &LOGICAL,
        scope_reset_reactions: &RESETS,
        timer_startup_actions: &[],
        required_bindings: TinyMapRef::from_slice(&REQUIRED),
        storage_bounds: &BOUNDS,
        ..super::images::IMAGE.clone()
    }
}
/// Builds the recurring-timer descriptor for the same-mode reset trace.
pub fn periodic() -> EnclaveImage<'static> {
    /// Compiled action timing, scope, and trigger declarations for this fixture variant.
    static ACTIONS: [ActionImage; 1] = [ActionImage::new(
        ScopeIndex::new(1),
        ActionSlotIndex::new(0),
        ActionTiming::Timer {
            period_nanos: Some(2),
        },
        SliceRange::new(0, 1),
        None,
    )];
    /// Compiled reaction declarations for this fixture variant.
    static REACTIONS: [ReactionImage; 1] = [ReactionImage::new(
        ReactorIndex::new(0),
        ScopeIndex::new(1),
        0,
        BindingSlotIndex::new(1),
        SliceRange::new(0, 0),
        SliceRange::new(0, 0),
        SliceRange::new(0, 0),
        SliceRange::new(0, 1),
    )
    .with_mode_effect(ModeEffectImage {
        target: ModeIndex::new(0),
        transition: TransitionKind::Reset,
    })];
    /// Compiled scope hierarchy, membership, and lifecycle ranges.
    static SCOPES: [ScopeImage; 3] = [
        ScopeImage::new(
            None,
            ReactorIndex::new(0),
            None,
            SliceRange::new(0, 3),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
        ),
        ScopeImage::new(
            Some(ScopeIndex::new(0)),
            ReactorIndex::new(0),
            Some(ModeIndex::new(0)),
            SliceRange::new(3, 1),
            SliceRange::new(0, 1),
            SliceRange::new(0, 1),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
        ),
        ScopeImage::new(
            Some(ScopeIndex::new(0)),
            ReactorIndex::new(0),
            Some(ModeIndex::new(1)),
            SliceRange::new(4, 1),
            SliceRange::new(1, 0),
            SliceRange::new(1, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
        ),
    ];
    /// Initial periodic timer event for the reset trace.
    static STARTS: [TimerStartupImage; 1] = [TimerStartupImage::new(ActionIndex::new(0), 5)];
    /// Logical actions owned by the corresponding modal scope ranges.
    static LOGICAL: [ActionIndex; 1] = [ActionIndex::new(0)];
    /// Mode filter that limits the fixture's reaction to its declared mode.
    static FILTER: [ModeIndex; 1] = [ModeIndex::new(0)];
    EnclaveImage {
        reactors: TinyMapRef::from_slice(&REACTORS),
        actions: TinyMapRef::from_slice(&ACTIONS),
        reactions: TinyMapRef::from_slice(&REACTIONS),
        modes: TinyMapRef::from_slice(&MODES),
        scopes: TinyMapRef::from_slice(&SCOPES),
        reaction_triggers: &super::images::TRIGGERS,
        reaction_modes: &FILTER,
        scope_descendants: &DESCENDANTS,
        scope_logical_actions: &LOGICAL,
        scope_timer_startups: &STARTS,
        timer_startup_actions: &STARTS,
        ..super::images::IMAGE.clone()
    }
}
