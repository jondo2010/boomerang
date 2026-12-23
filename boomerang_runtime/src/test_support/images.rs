//! Small compiled topology and companion tables shared by local scheduler tests.
//!
//! The fixture variants select timers, physical input, multiple reactor scopes, or deferred quotas while retaining explicit binding identities.
//! They describe inputs to the production validation and execution paths; they do not implement an alternate execution engine.

// Image tables adapted from the compiled scheduler fixture. No execution helpers.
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

/// Validates the minimal timer descriptor and its local policy companion.
pub fn local() -> LocalScheduleView<'static> {
    LocalScheduleView::new(EnclaveImageView::new(IMAGE.clone()).unwrap(), LOCAL).unwrap()
}
/// Test binding registry for the timer fixture's state and reaction callbacks.
pub struct Bindings;
impl crate::execution::setup::BindingRegistry for Bindings {
    /// Returns the timer fixture's declared callback kind at the supplied slot.
    fn kind(&self, slot: BindingSlotIndex) -> Option<BindingKind> {
        REQUIRED_BINDINGS
            .get(slot.as_u32() as usize)
            .map(|r| r.kind())
    }
}
/// Returns the purely logical test profile on execution epoch one.
pub fn profile() -> crate::execution::setup::ExecutionProfile {
    crate::execution::setup::ExecutionProfile {
        epoch: crate::time::ExecutionEpoch(1),
        pacing: crate::execution::setup::Pacing::Logical,
        physical_mapping: false,
        allow_execute_late: false,
    }
}

/// Builds the timer fixture with a declared action-scheduling permission.
pub fn scheduling_local() -> LocalScheduleView<'static> {
    /// Exact action destinations that the scheduling fixture permits.
    static REFS: [ActionIndex; 1] = [ActionIndex::new(0)];
    /// Compiled reaction declarations for this fixture variant.
    static REACTIONS: [ReactionImage; 1] = [ReactionImage::new(
        ReactorIndex::new(0),
        ScopeIndex::new(0),
        0,
        BindingSlotIndex::new(1),
        SliceRange::new(0, 0),
        SliceRange::new(0, 0),
        SliceRange::new(0, 1),
        SliceRange::new(0, 0),
    )];
    let image = EnclaveImageView::new(EnclaveImage {
        reactions: TinyMapRef::from_slice(&REACTIONS),
        reaction_actions: &REFS,
        ..IMAGE.clone()
    })
    .unwrap();
    LocalScheduleView::new(image, LOCAL).unwrap()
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
impl crate::execution::setup::BindingRegistry for NativeBindings {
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

/// Builds two independent local reactors with native input affecting only the first reactor.
pub fn two_native() -> LocalScheduleView<'static> {
    /// Two independent reactor ownership rows for scoped progress tests.
    static TWO_REACTORS: [ReactorImage; 2] = [
        ReactorImage::new(
            BindingSlotIndex::new(0),
            StateSlotIndex::new(0),
            ScopeIndex::new(0),
            IndexSpan::new(0, 0),
            None,
            None,
        ),
        ReactorImage::new(
            BindingSlotIndex::new(0),
            StateSlotIndex::new(1),
            ScopeIndex::new(1),
            IndexSpan::new(0, 0),
            None,
            None,
        ),
    ];
    /// Independent root scopes for the two-reactor fixture.
    static TWO_SCOPES: [ScopeImage; 2] = [
        ScopeImage::new(
            None,
            ReactorIndex::new(0),
            None,
            SliceRange::new(0, 1),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
        ),
        ScopeImage::new(
            None,
            ReactorIndex::new(1),
            None,
            SliceRange::new(1, 1),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
        ),
    ];
    /// Canonical root-scope membership for the two independent reactors.
    static TWO_DESCENDANTS: [ScopeIndex; 2] = [ScopeIndex::new(0), ScopeIndex::new(1)];
    /// Concrete state and callback storage bounds for the two-reactor fixture.
    static TWO_BOUNDS: StorageBounds = StorageBounds::new(2, 1, 1, 0, 0, 0);
    let native = native();
    let image = EnclaveImageView::new(EnclaveImage {
        reactors: TinyMapRef::from_slice(&TWO_REACTORS),
        scopes: TinyMapRef::from_slice(&TWO_SCOPES),
        scope_descendants: &TWO_DESCENDANTS,
        storage_bounds: &TWO_BOUNDS,
        actions: native.enclave().actions(),
        required_bindings: native.enclave().required_bindings(),
        timer_startup_actions: &[],
        ..IMAGE.clone()
    })
    .unwrap();
    LocalScheduleView::new(image, LOCAL).unwrap()
}

/// Runs a borrowed deadline fixture with matching body and handler effect declarations.
pub fn with_timed<R>(
    miss: DeadlineMissImage,
    external: bool,
    run: impl FnOnce(LocalScheduleView<'_>) -> R,
) -> R {
    with_timed_effects(miss, external, external, run)
}
/// Runs a borrowed deadline fixture with independently selected body and handler effects.
pub fn with_timed_effects<R>(
    miss: DeadlineMissImage,
    body_effect: bool,
    handler_effect: bool,
    run: impl FnOnce(LocalScheduleView<'_>) -> R,
) -> R {
    let reactions = [
        REACTIONS[0].clone().with_external_effect(body_effect),
        REACTIONS[0].clone().with_external_effect(handler_effect),
    ];
    let policies = [
        ReactionPolicyImage {
            deadline: Some(StartDeadlineImage {
                relative_nanos: 2_000_000,
                on_miss: miss,
            }),
            ..POLICY
        },
        POLICY,
    ];
    let image = EnclaveImageView::new(EnclaveImage {
        reactions: TinyMapRef::from_slice(&reactions),
        ..IMAGE.clone()
    })
    .unwrap();
    let affected = [SliceRange::new(0, 1), SliceRange::new(0, 1)];
    let local = LocalScheduleImage {
        reactions: TinyMapRef::from_slice(&policies),
        reaction_dependants: TinyMapRef::from_slice(&affected),
        ..LOCAL
    };
    run(LocalScheduleView::new(image, local).unwrap())
}

/// Runs a borrowed external-effect fixture with one declared operation permit per invocation.
#[cfg(feature = "deferred-effects")]
pub fn with_deferred<R>(run: impl FnOnce(LocalScheduleView<'_>) -> R) -> R {
    with_timed(DeadlineMissImage::Skip, true, |base| {
        let policies = [
            ReactionPolicyImage {
                deferred_operations: 1,
                ..POLICY
            },
            POLICY,
        ];
        let companion = LocalScheduleImage {
            reactions: TinyMapRef::from_slice(&policies),
            capacities: LocalCapacityImage {
                deferred_operations: 2,
                acknowledgments: 2,
                ..CAPACITIES
            },
            ..*base.local()
        };
        run(LocalScheduleView::new(base.enclave().reborrow(), companion).unwrap())
    })
}

/// Adapts the recurring-timer trace with one declared shutdown reaction.
pub fn shutdown_timer() -> LocalScheduleView<'static> {
    /// Compiled action timing, scope, and trigger declarations for this fixture variant.
    static ACTIONS: [ActionImage; 2] = [
        ActionImage::new(
            ScopeIndex::new(0),
            ActionSlotIndex::new(0),
            ActionTiming::Timer {
                period_nanos: Some(5),
            },
            SliceRange::new(0, 1),
            None,
        ),
        ActionImage::new(
            ScopeIndex::new(0),
            ActionSlotIndex::new(1),
            ActionTiming::Shutdown,
            SliceRange::new(1, 1),
            None,
        ),
    ];
    /// Compiled reaction declarations for this fixture variant.
    static REACTIONS: [ReactionImage; 2] = [
        ReactionImage::new(
            ReactorIndex::new(0),
            ScopeIndex::new(0),
            0,
            BindingSlotIndex::new(1),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
        ),
        ReactionImage::new(
            ReactorIndex::new(0),
            ScopeIndex::new(0),
            1,
            BindingSlotIndex::new(1),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
        ),
    ];
    /// Compiled dependency-level and reaction destinations for action delivery.
    static TRIGGERS: [LevelReactionImage; 2] = [
        LevelReactionImage::new(0, ReactionIndex::new(0)),
        LevelReactionImage::new(1, ReactionIndex::new(1)),
    ];
    /// Declared terminal reaction and its executor-owned input action.
    static SHUTDOWN: [LifecycleReactionImage; 1] = [LifecycleReactionImage::new(
        LevelReactionImage::new(1, ReactionIndex::new(1)),
        ActionIndex::new(1),
    )];
    /// Concrete storage-slot bounds required by this fixture descriptor.
    static BOUNDS: StorageBounds = StorageBounds::new(1, 2, 2, 0, 0, 0);
    /// Initial timer event used by the graceful-shutdown trace.
    static START: [TimerStartupImage; 1] = [TimerStartupImage::new(ActionIndex::new(0), 5)];
    /// Executor-owned action that supplies the shutdown reaction's unit input.
    static STOP: [ActionIndex; 1] = [ActionIndex::new(1)];
    /// Canonical affected-reactor ranges for the fixture's dense domains.
    static RANGES: [SliceRange<ReactorIndex>; 2] = [SliceRange::new(0, 1), SliceRange::new(0, 1)];
    static SHUTDOWN_SCOPES: [ScopeImage; 1] = [ScopeImage::new(
        None,
        ReactorIndex::new(0),
        None,
        SliceRange::new(0, 1),
        SliceRange::new(0, 0),
        SliceRange::new(0, 0),
        SliceRange::new(0, 0),
        SliceRange::new(0, 0),
        SliceRange::new(0, 1),
    )];
    let enclave = EnclaveImageView::new(EnclaveImage {
        actions: TinyMapRef::from_slice(&ACTIONS),
        reactions: TinyMapRef::from_slice(&REACTIONS),
        reaction_triggers: &TRIGGERS,
        storage_bounds: &BOUNDS,
        timer_startup_actions: &START,
        scopes: TinyMapRef::from_slice(&SHUTDOWN_SCOPES),
        scope_shutdown_reactions: &SHUTDOWN,
        shutdown_reactions: &SHUTDOWN,
        shutdown_actions: &STOP,
        ..IMAGE.clone()
    })
    .unwrap();
    LocalScheduleView::new(
        enclave,
        LocalScheduleImage {
            reactions: TinyMapRef::from_slice(&[POLICY, POLICY]),
            action_dependants: TinyMapRef::from_slice(&RANGES),
            reaction_dependants: TinyMapRef::from_slice(&RANGES),
            ..LOCAL
        },
    )
    .unwrap()
}

/// Two independent timer reactions at one compiler dependency level.
///
/// This image exercises batch execution through real action delivery and trigger propagation.
pub fn batch() -> LocalScheduleView<'static> {
    static REACTIONS: [ReactionImage; 2] = [
        ReactionImage::new(
            ReactorIndex::new(0),
            ScopeIndex::new(0),
            0,
            BindingSlotIndex::new(1),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
        ),
        ReactionImage::new(
            ReactorIndex::new(1),
            ScopeIndex::new(1),
            0,
            BindingSlotIndex::new(1),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
            SliceRange::new(0, 0),
        ),
    ];
    static ACTIONS: [ActionImage; 1] = [ActionImage::new(
        ScopeIndex::new(0),
        ActionSlotIndex::new(0),
        ActionTiming::Timer { period_nanos: None },
        SliceRange::new(0, 2),
        None,
    )];
    static TRIGGERS: [LevelReactionImage; 2] = [
        LevelReactionImage::new(0, ReactionIndex::new(0)),
        LevelReactionImage::new(0, ReactionIndex::new(1)),
    ];
    static POLICIES: [ReactionPolicyImage; 2] = [POLICY, POLICY];
    static RANGES: [SliceRange<ReactorIndex>; 2] = [SliceRange::new(0, 1), SliceRange::new(1, 1)];
    static ACTION_RANGES: [SliceRange<ReactorIndex>; 1] = [SliceRange::new(0, 2)];
    static DEPENDANTS: [ReactorIndex; 2] = [ReactorIndex::new(0), ReactorIndex::new(1)];
    static DESCENDANTS: [ScopeIndex; 2] = [ScopeIndex::new(0), ScopeIndex::new(1)];
    static BOUNDS: StorageBounds = StorageBounds::new(2, 1, 2, 0, 0, 0);
    let base = two_native();
    let enclave = EnclaveImageView::new(EnclaveImage {
        reactors: base.enclave().reactors(),
        scopes: base.enclave().scopes(),
        reactions: TinyMapRef::from_slice(&REACTIONS),
        actions: TinyMapRef::from_slice(&ACTIONS),
        reaction_triggers: &TRIGGERS,
        scope_descendants: &DESCENDANTS,
        storage_bounds: &BOUNDS,
        ..IMAGE.clone()
    })
    .unwrap();
    LocalScheduleView::new(
        enclave,
        LocalScheduleImage {
            reactions: TinyMapRef::from_slice(&POLICIES),
            action_dependants: TinyMapRef::from_slice(&ACTION_RANGES),
            reaction_dependants: TinyMapRef::from_slice(&RANGES),
            dependants: &DEPENDANTS,
            capacities: LocalCapacityImage {
                active_invocations: 2,
                ..CAPACITIES
            },
        },
    )
    .unwrap()
}
