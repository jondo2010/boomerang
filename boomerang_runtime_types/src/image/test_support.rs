//! Shared validation inputs and fixture builders.
use super::*;

pub(super) const fn federate_image(
    id: &'static str,
    target: &'static str,
    runtime: &'static str,
    enclaves: IndexSpan<EnclaveIndex>,
) -> FederateImage<'static> {
    FederateImage::new(
        FederateId::new(id),
        TargetId::new(target),
        RuntimeBackendId::new(runtime),
        enclaves,
    )
}

pub(super) const fn route_image(
    boundary: &'static str,
    local_port: PortIndex,
    direction: RouteDirection,
    timing_domain: TimingDomain,
    delay_nanos: u64,
) -> RouteImage<'static> {
    RouteImage::new(
        BoundaryId::new(boundary),
        local_port,
        direction,
        timing_domain,
        delay_nanos,
    )
}

pub(super) const fn binding_image(
    id: &'static str,
    kind: BindingKind,
) -> RequiredBindingImage<'static> {
    RequiredBindingImage::new(BindingSlotId::new(id), kind)
}

pub(super) const RANGE_0_0: SliceRange<PortIndex> = SliceRange::new(0, 0);

pub(super) const REACTORS: [ReactorImage; 2] = [
    ReactorImage::new(
        BindingSlotIndex::new(2),
        StateSlotIndex::new(0),
        ScopeIndex::new(0),
        IndexSpan::new(0, 1),
        Some(ModeIndex::new(0)),
        Some(BankInfoImage::new(0, 2)),
    ),
    ReactorImage::new(
        BindingSlotIndex::new(3),
        StateSlotIndex::new(1),
        ScopeIndex::new(2),
        IndexSpan::new(1, 0),
        None,
        Some(BankInfoImage::new(1, 2)),
    ),
];
pub(super) static ACTIONS: [ActionImage; 1] = [ActionImage::new(
    ScopeIndex::new(1),
    ActionSlotIndex::new(0),
    ActionTiming::Standard {
        domain: TimingDomain::Logical,
        min_delay_nanos: 7,
    },
    SliceRange::new(0, 2),
    Some(BindingSlotIndex::new(5)),
)];
pub(super) static PORTS: [PortImage; 2] = [
    PortImage::new(
        ScopeIndex::new(0),
        SliceRange::new(2, 1),
        BindingSlotIndex::new(4),
    ),
    PortImage::new(
        ScopeIndex::new(2),
        SliceRange::new(3, 1),
        BindingSlotIndex::new(4),
    ),
];
pub(super) const REACTIONS: [ReactionImage; 2] = [
    ReactionImage::new(
        ReactorIndex::new(0),
        ScopeIndex::new(1),
        0,
        BindingSlotIndex::new(0),
        SliceRange::new(0, 1),
        SliceRange::new(0, 1),
        SliceRange::new(0, 1),
        SliceRange::new(0, 1),
    ),
    ReactionImage::new(
        ReactorIndex::new(1),
        ScopeIndex::new(2),
        1,
        BindingSlotIndex::new(1),
        SliceRange::new(1, 1),
        SliceRange::new(1, 0),
        SliceRange::new(1, 0),
        SliceRange::new(1, 0),
    ),
];
pub(super) static MODES: [ModeImage; 1] =
    [ModeImage::new(ReactorIndex::new(0), ScopeIndex::new(1))];
pub(super) const SCOPES: [ScopeImage; 3] = [
    ScopeImage::new(
        None,
        ReactorIndex::new(0),
        None,
        SliceRange::new(0, 2),
        SliceRange::new(0, 1),
        SliceRange::new(0, 1),
        SliceRange::new(0, 0),
        SliceRange::new(0, 0),
        SliceRange::new(0, 0),
    ),
    ScopeImage::new(
        Some(ScopeIndex::new(0)),
        ReactorIndex::new(0),
        Some(ModeIndex::new(0)),
        SliceRange::new(2, 1),
        SliceRange::new(1, 1),
        SliceRange::new(1, 1),
        SliceRange::new(0, 1),
        SliceRange::new(0, 1),
        SliceRange::new(0, 1),
    ),
    ScopeImage::new(
        None,
        ReactorIndex::new(1),
        None,
        SliceRange::new(3, 1),
        SliceRange::new(2, 0),
        SliceRange::new(2, 0),
        SliceRange::new(1, 0),
        SliceRange::new(1, 0),
        SliceRange::new(1, 0),
    ),
];
pub(super) static REACTION_TRIGGERS: [LevelReactionImage; 4] = [
    LevelReactionImage::new(0, ReactionIndex::new(0)),
    LevelReactionImage::new(1, ReactionIndex::new(1)),
    LevelReactionImage::new(0, ReactionIndex::new(0)),
    LevelReactionImage::new(1, ReactionIndex::new(1)),
];
pub(super) static REACTION_USE_PORTS: [PortIndex; 2] = [PortIndex::new(0), PortIndex::new(1)];
pub(super) static REACTION_EFFECT_PORTS: [PortIndex; 1] = [PortIndex::new(1)];
pub(super) static REACTION_ACTIONS: [ActionIndex; 1] = [ActionIndex::new(0)];
pub(super) static REACTION_MODES: [ModeIndex; 1] = [ModeIndex::new(0)];
pub(super) static SCOPE_DESCENDANTS: [ScopeIndex; 4] = [
    ScopeIndex::new(0),
    ScopeIndex::new(1),
    ScopeIndex::new(1),
    ScopeIndex::new(2),
];
pub(super) static SCOPE_LOGICAL_ACTIONS: [ActionIndex; 2] =
    [ActionIndex::new(0), ActionIndex::new(0)];
pub(super) static SCOPE_TIMER_STARTUPS: [TimerStartupImage; 2] = [
    TimerStartupImage::new(ActionIndex::new(0), 5),
    TimerStartupImage::new(ActionIndex::new(0), 5),
];
pub(super) static SCOPE_RESET_REACTIONS: [LevelReactionImage; 1] =
    [LevelReactionImage::new(0, ReactionIndex::new(0))];
pub(super) static SCOPE_STARTUP_REACTIONS: [LifecycleReactionImage; 1] =
    [LifecycleReactionImage::new(
        LevelReactionImage::new(0, ReactionIndex::new(0)),
        ActionIndex::new(0),
    )];
pub(super) static SCOPE_SHUTDOWN_REACTIONS: [LifecycleReactionImage; 1] =
    [LifecycleReactionImage::new(
        LevelReactionImage::new(0, ReactionIndex::new(0)),
        ActionIndex::new(0),
    )];
pub(super) static STARTUP_ACTIONS: [TimerStartupImage; 1] =
    [TimerStartupImage::new(ActionIndex::new(0), 0)];
pub(super) static TIMER_STARTUP_ACTIONS: [TimerStartupImage; 1] =
    [TimerStartupImage::new(ActionIndex::new(0), 5)];
pub(super) static SHUTDOWN_REACTIONS: [LifecycleReactionImage; 1] = [LifecycleReactionImage::new(
    LevelReactionImage::new(1, ReactionIndex::new(1)),
    ActionIndex::new(0),
)];
pub(super) static SHUTDOWN_ACTIONS: [ActionIndex; 1] = [ActionIndex::new(0)];
pub(super) static ROUTES: [RouteImage; 1] = [route_image(
    "network/in",
    PortIndex::new(1),
    RouteDirection::Inbound,
    TimingDomain::Physical,
    10,
)];
pub(super) static OUTBOUND_ROUTES: [RouteImage; 1] = [route_image(
    "network/in",
    PortIndex::new(1),
    RouteDirection::Outbound,
    TimingDomain::Physical,
    10,
)];
pub(super) static MISMATCHED_OUTBOUND_ROUTES: [RouteImage; 1] = [route_image(
    "network/in",
    PortIndex::new(1),
    RouteDirection::Outbound,
    TimingDomain::Logical,
    10,
)];
pub(super) static MISMATCHED_DELAY_ROUTES: [RouteImage; 1] = [route_image(
    "network/in",
    PortIndex::new(1),
    RouteDirection::Outbound,
    TimingDomain::Physical,
    11,
)];
pub(super) static EMPTY_ROUTES: [RouteImage; 0] = [];
pub(super) static REQUIRED_BINDINGS: [RequiredBindingImage; 6] = [
    binding_image("reaction/r0", BindingKind::Reaction),
    binding_image("reaction/r1", BindingKind::Reaction),
    binding_image("state/r0", BindingKind::StateInitializer),
    binding_image("state/r1", BindingKind::StateInitializer),
    binding_image("twork", BindingKind::Port),
    binding_image("work", BindingKind::Action),
];

pub(super) const IMAGE: EnclaveImage<'static> = EnclaveImage {
    enclave_id: EnclaveId::new("plant/control"),
    reactors: TinyMapRef::from_slice(&REACTORS),
    actions: TinyMapRef::from_slice(&ACTIONS),
    ports: TinyMapRef::from_slice(&PORTS),
    reactions: TinyMapRef::from_slice(&REACTIONS),
    modes: TinyMapRef::from_slice(&MODES),
    scopes: TinyMapRef::from_slice(&SCOPES),
    reaction_triggers: &REACTION_TRIGGERS,
    reaction_use_ports: &REACTION_USE_PORTS,
    reaction_effect_ports: &REACTION_EFFECT_PORTS,
    reaction_actions: &REACTION_ACTIONS,
    reaction_modes: &REACTION_MODES,
    scope_descendants: &SCOPE_DESCENDANTS,
    scope_logical_actions: &SCOPE_LOGICAL_ACTIONS,
    scope_timer_startups: &SCOPE_TIMER_STARTUPS,
    scope_reset_reactions: &SCOPE_RESET_REACTIONS,
    scope_startup_reactions: &SCOPE_STARTUP_REACTIONS,
    scope_shutdown_reactions: &SCOPE_SHUTDOWN_REACTIONS,
    startup_actions: &STARTUP_ACTIONS,
    timer_startup_actions: &TIMER_STARTUP_ACTIONS,
    shutdown_reactions: &SHUTDOWN_REACTIONS,
    shutdown_actions: &SHUTDOWN_ACTIONS,
    routes: TinyMapRef::from_slice(&ROUTES),
    required_bindings: TinyMapRef::from_slice(&REQUIRED_BINDINGS),
    storage_bounds: &StorageBounds::new(2, 1, 8, 0, 0, 4),
};

pub(super) const VALIDATED_IMAGE: EnclaveImageView<'static> = match EnclaveImageView::new(IMAGE) {
    Ok(view) => view,
    Err(_) => panic!("valid Enclave image fixture rejected"),
};

pub(super) const NON_ASCII_IMAGE: EnclaveImage<'static> = EnclaveImage {
    enclave_id: EnclaveId::new("plänt/控制"),
    ..IMAGE
};
pub(super) const VALIDATED_NON_ASCII_IMAGE: EnclaveImageView<'static> =
    match EnclaveImageView::new(NON_ASCII_IMAGE) {
        Ok(view) => view,
        Err(_) => panic!("valid non-ASCII Enclave identity rejected"),
    };
pub(super) const UNICODE_WHITESPACE_IMAGE: EnclaveImage<'static> = EnclaveImage {
    enclave_id: EnclaveId::new("\u{2003}plant/control"),
    ..IMAGE
};
pub(super) const UNICODE_WHITESPACE_ERROR: ImageValidationError<'static> =
    match EnclaveImageView::new(UNICODE_WHITESPACE_IMAGE) {
        Ok(_) => panic!("Unicode whitespace identity accepted"),
        Err(error) => error,
    };
pub(super) const UNICODE_CONTROL_IMAGE: EnclaveImage<'static> = EnclaveImage {
    enclave_id: EnclaveId::new("plant/control\u{80}"),
    ..IMAGE
};
pub(super) const UNICODE_CONTROL_ERROR: ImageValidationError<'static> =
    match EnclaveImageView::new(UNICODE_CONTROL_IMAGE) {
        Ok(_) => panic!("Unicode control identity accepted"),
        Err(error) => error,
    };

pub(super) const SECOND_IMAGE: EnclaveImage<'static> = EnclaveImage {
    enclave_id: EnclaveId::new("plant/otherx"),
    routes: TinyMapRef::from_slice(&OUTBOUND_ROUTES),
    ..IMAGE
};
pub(super) static CHECKED_ENCLAVE_IMAGES: [EnclaveImage<'static>; 2] = [IMAGE, SECOND_IMAGE];
pub(super) static REVERSED_ENCLAVE_IMAGES: [EnclaveImage<'static>; 2] = [SECOND_IMAGE, IMAGE];
pub(super) static DUPLICATE_ENCLAVE_IMAGES: [EnclaveImage<'static>; 2] = [IMAGE, IMAGE];
pub(super) static DUPLICATE_ROUTE_HALF_ENCLAVE_IMAGES: [EnclaveImage<'static>; 2] = [
    IMAGE,
    EnclaveImage {
        enclave_id: EnclaveId::new("plant/otherx"),
        ..IMAGE
    },
];
pub(super) static MISMATCHED_ROUTE_PAIR_ENCLAVE_IMAGES: [EnclaveImage<'static>; 2] = [
    IMAGE,
    EnclaveImage {
        enclave_id: EnclaveId::new("plant/otherx"),
        routes: TinyMapRef::from_slice(&MISMATCHED_OUTBOUND_ROUTES),
        ..IMAGE
    },
];
pub(super) static MISMATCHED_ROUTE_DELAY_ENCLAVE_IMAGES: [EnclaveImage<'static>; 2] = [
    IMAGE,
    EnclaveImage {
        enclave_id: EnclaveId::new("plant/otherx"),
        routes: TinyMapRef::from_slice(&MISMATCHED_DELAY_ROUTES),
        ..IMAGE
    },
];
pub(super) static EMPTY_ENCLAVE_IMAGES: [EnclaveImage<'static>; 0] = [];
pub(super) static EMPTY_REACTOR_IMAGES: [ReactorImage; 0] = [];
pub(super) static STRUCTURALLY_INVALID_ENCLAVE_IMAGES: [EnclaveImage<'static>; 1] =
    [EnclaveImage {
        reactors: TinyMapRef::from_slice(&EMPTY_REACTOR_IMAGES),
        ..IMAGE
    }];
pub(super) const FEDERATES: [FederateImage; 1] = [federate_image(
    "host",
    "aarch64-unknown-linux-gnu",
    "hosted",
    IndexSpan::new(0, 2),
)];
pub(super) static ENCLAVES: [EnclaveImage<'static>; 2] = [IMAGE, SECOND_IMAGE];
pub(super) static FEDERATION_MEMBERS: [FederateIndex; 1] = [FederateIndex::new(0)];
pub(super) const FEDERATION: GlobalFederationImage<'static> =
    GlobalFederationImage::new(&FEDERATION_MEMBERS, &[]);
pub(super) const COMPILED: CompiledDeploymentImage<'static> = CompiledDeploymentImage {
    federation: FEDERATION,
    federates: TinyMapRef::from_slice(&FEDERATES),
    enclaves: TinyMapRef::from_slice(&ENCLAVES),
    coordination: CoordinationProjection::Local,
};
pub(super) static RTI_IDENTITIES: [&str; 1] = ["x"];

pub(super) fn rti_fixture<'a>(
    members: &'a [RtiMemberImage],
    dependencies: &'a [RtiDependencyImage],
    routes: &'a [RtiRouteImage<'a>],
    flows: &'a [&'a str],
) -> RtiImage<'a> {
    RtiImage::new(
        TinyMapRef::from_slice(members),
        dependencies,
        &[],
        TinyMapRef::from_slice(routes),
        IdentityTable::from_slice(flows),
        IdentityTable::from_slice(&[]),
        IdentityTable::from_slice(&RTI_IDENTITIES),
        IdentityTable::from_slice(&RTI_IDENTITIES),
    )
}
