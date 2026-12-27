//! Route timing, endpoint validation, and publication through the scheduler and ingress gate.
use super::*;
use crate::{
    execution::{
        failure::DeterministicSignal,
        ingress::{Claim, IngressBacking, IngressBinding},
        invocation::{ActualInvocation, Command, InvocationReport},
        setup::*,
    },
    sched::{
        admission::{AdmissionExt, AdmissionGate},
        effects::{NoDeferred, OutputOutcome},
        machine::{Machine, Terminal, Transition},
    },
    storage::{
        inline_table, scheduler::InlineSchedulerStorage, InlineTable, PayloadHandle, PayloadPool,
        PayloadSlot, Slot,
    },
    test_support::images::*,
    time::Tag,
};
use core::time::Duration;
use tinymap::{SliceRange, TinyMapRef};

mod compiled;
mod cycles;

type Values<const N: usize> = PayloadPool<u32, InlineTable<PayloadSlot, Slot<u32>, N>>;

fn values<const N: usize>() -> Values<N> {
    PayloadPool::new(
        profile().epoch,
        inline_table(N, |_| Slot::default()).unwrap(),
    )
    .unwrap()
}

impl<const N: usize> IngressBinding<u32> for Values<N> {
    fn insert_ingress(
        &mut self,
        _: ActionIndex,
        value: u32,
    ) -> Result<PayloadHandle, (ExecutionError, u32)> {
        self.insert(value)
    }

    fn insert_route(
        &mut self,
        _: RouteIndex,
        value: u32,
    ) -> Result<PayloadHandle, (ExecutionError, u32)> {
        self.insert(value)
    }
}

fn body(commands: &mut [Option<Command>]) -> InvocationReport<'_> {
    InvocationReport {
        actual: ActualInvocation::Body,
        effect: OutputOutcome::NotReported,
        commands,
    }
}

fn route_machine<'i, const ROUTES: usize>(
    view: LocalScheduleView<'i>,
    bindings: &impl BindingRegistry,
) -> (
    Machine<'i, InlineSchedulerStorage<8, 8>, NoDeferred>,
    IngressBacking<'i, u32, 8, 8, ROUTES>,
) {
    let prepared = Prepared::new(view, profile(), bindings, false).unwrap();
    let gate = IngressBacking::new(prepared.image().reborrow(), profile().epoch).unwrap();
    let storage = InlineSchedulerStorage::new(prepared.image()).unwrap();
    (Machine::new(prepared, storage, NoDeferred).unwrap(), gate)
}

fn peer_binding(peer: RouteImage<'static>) -> RouteBinding<'static> {
    RouteBinding {
        peer: Endpoint::Local {
            route: peer,
            payload_types_match: true,
        },
        peer_image: None,
    }
}

fn route(direction: RouteDirection, delay: u64) -> RouteImage<'static> {
    RouteImage::new(
        BoundaryId::new("pipe"),
        PortIndex::new(0),
        direction,
        TimingDomain::Logical,
        delay,
    )
}

#[test]
fn logical_route_preserves_zero_delay_microstep_and_resets_positive_delay() {
    let tag = Tag::new(Duration::from_nanos(7), 3);
    assert_eq!(
        logical_tag(tag, 0).unwrap(),
        Tag::new(Duration::from_nanos(7), 3)
    );
    assert_eq!(
        logical_tag(tag, 5).unwrap(),
        Tag::new(Duration::from_nanos(12), 0)
    );
    assert!(logical_tag(Tag::new(Duration::MAX, 0), 1).is_err());
}

const DEPS: RouteDependencyImage = RouteDependencyImage {
    local_source: None,
    upstream: SliceRange::new(0, 0),
    shutdown: false,
    actions: SliceRange::new(0, 1),
    reactions: SliceRange::new(0, 1),
    reactors: SliceRange::new(0, 1),
};
static ROWS: [RouteDependencyImage; 2] = [DEPS; 2];
static ACTION_KEYS: [ActionIndex; 1] = [ActionIndex::new(0)];
static REACTION_KEYS: [ReactionIndex; 1] = [ReactionIndex::new(0)];
static REACTOR_KEYS: [ReactorIndex; 1] = [ReactorIndex::new(0)];
static PORT_KEYS: [PortIndex; 1] = [PortIndex::new(0)];
static ROUTE_REACTIONS: [ReactionImage; 1] = [ReactionImage::new(
    ReactorIndex::new(0),
    ScopeIndex::new(0),
    0,
    BindingSlotIndex::new(1),
    SliceRange::new(0, 0),
    SliceRange::new(0, 1),
    SliceRange::new(0, 0),
    SliceRange::new(0, 0),
)];
static PORTS: [PortImage; 1] = [PortImage::new(
    ScopeIndex::new(0),
    SliceRange::new(0, 1),
    BindingSlotIndex::new(2),
)];
static BINDINGS: [RequiredBindingImage; 3] = [
    RequiredBindingImage::new(BindingSlotId::new("astate"), BindingKind::StateInitializer),
    RequiredBindingImage::new(BindingSlotId::new("breaction"), BindingKind::Reaction),
    RequiredBindingImage::new(BindingSlotId::new("cport"), BindingKind::Port),
];

fn checked<'a>(routes: &'a [RouteImage<'static>]) -> LocalScheduleView<'a> {
    let image = EnclaveImage {
        routes: TinyMapRef::from_slice(routes),
        ports: TinyMapRef::from_slice(&PORTS),
        reactions: TinyMapRef::from_slice(&ROUTE_REACTIONS),
        reaction_effect_ports: &PORT_KEYS,
        required_bindings: TinyMapRef::from_slice(&BINDINGS),
        ..IMAGE.clone()
    };
    LocalScheduleView::new(EnclaveImageView::new(image).unwrap(), LOCAL)
        .unwrap()
        .with_routes(LocalRouteScheduleImage {
            routes: TinyMapRef::from_slice(&ROWS[..routes.len()]),
            upstream: &[],
            actions: &ACTION_KEYS,
            reactions: &REACTION_KEYS,
            reactors: &REACTOR_KEYS,
        })
        .unwrap()
}

#[test]
fn source_publication_remains_accountable_until_destination_admission() {
    source_publication(SourceCase::Accepted);
}

#[test]
fn abort_cancels_the_retained_source_ticket_and_releases_its_payload() {
    source_publication(SourceCase::Abort);
}

#[test]
fn a_retained_publication_still_checks_gate_identity() {
    source_publication(SourceCase::ForeignGate);
}

#[test]
fn internal_route_rejection_fails_execution_and_preserves_source_ownership() {
    source_publication(SourceCase::Saturated);
    source_publication(SourceCase::Closed);
}

enum SourceCase {
    Accepted,
    Abort,
    ForeignGate,
    Saturated,
    Closed,
}

fn source_publication(case: SourceCase) {
    let routes = [route(RouteDirection::Outbound, 5)];
    let registry = Registry(Some(peer_binding(route(RouteDirection::Inbound, 5))));
    let (mut machine, mut gate) = route_machine::<1>(checked(&routes), &registry);
    let mut pool = values::<2>();
    let invocation = loop {
        if let Transition::Dispatch(invocation) = machine.advance(&mut gate).unwrap() {
            break invocation;
        }
    };
    let source_tag = invocation.tag();
    let mut commands = [Some(Command::SetPort {
        port: PortIndex::new(0),
        payload: pool.insert(11).unwrap(),
    })];
    machine.complete(invocation, body(&mut commands)).unwrap();
    let publication = loop {
        if let Transition::Publish(publication) = machine.advance(&mut gate).unwrap() {
            break publication;
        }
    };
    assert_eq!(
        publication.kind(),
        RoutePublicationKind::Payload {
            port: PortIndex::new(0),
            tag: Some(Tag::new(Duration::from_nanos(50_000_005), 0))
        }
    );
    assert_eq!(source_tag, Tag::new(Duration::from_nanos(50_000_000), 0));
    assert_eq!(
        pool.get(machine.port_value(PortIndex::new(0)).unwrap()),
        Ok(&11)
    );
    assert!(machine.pending_publication().is_some());
    if matches!(case, SourceCase::ForeignGate) {
        let mut foreign =
            IngressBacking::<u32, 8, 8, 1>::new(checked(&routes), crate::time::ExecutionEpoch(999))
                .unwrap();
        assert!(matches!(
            machine.advance(&mut foreign),
            Err(ExecutionError::Invocation)
        ));
        return;
    }
    if matches!(case, SourceCase::Abort) {
        machine
            .request_stop(crate::sched::lifecycle::StopRequest::Abort)
            .unwrap();
        let mut released = 0;
        for _ in 0..1000 {
            match machine.advance(&mut gate).unwrap() {
                Transition::Release(payload) => {
                    assert_eq!(pool.take(payload), Ok(11));
                    released += 1;
                }
                Transition::Terminal(_) => break,
                _ => {}
            }
        }
        assert_eq!(released, 1);
        assert!(machine.pending_publication().is_none());
        return;
    }
    let inputs = [route(RouteDirection::Inbound, 5)];
    let mut destination =
        IngressBacking::<u32, 8, 8, 1>::new(checked(&inputs), profile().epoch).unwrap();
    if matches!(case, SourceCase::Saturated | SourceCase::Closed) {
        use crate::execution::driver::{Bindings, Driver, ExecutionPolicy, NoClock};
        use crate::execution::invocation::CallbackOutcome;
        use crate::sched::lifecycle::DriverRelease;
        use crate::sched::{effects::EffectPolicy, machine::Terminal};
        use crate::storage::scheduler::SchedulerStorage;
        if matches!(case, SourceCase::Closed) {
            destination.close().unwrap();
        } else {
            for sequence in 1..=2 {
                submit_logical(
                    &mut destination,
                    &DeterministicSignal::default(),
                    RouteIndex::new(0),
                    sequence,
                    Tag::new(Duration::from_nanos(50_000_005), 0),
                    99,
                )
                .unwrap();
            }
        }
        struct Adapter<'a> {
            destination: IngressBacking<'a, u32, 8, 8, 1>,
            rejected: Option<u32>,
        }
        impl Bindings<()> for Adapter<'_> {
            fn publish_route<
                S: SchedulerStorage,
                E: EffectPolicy<Permits = ()>,
                C: crate::execution::timing::Clock,
            >(
                &mut self,
                ticket: RoutePublication,
                _: &Machine<'_, S, E>,
                _: &mut C,
            ) -> Result<(), ExecutionError> {
                let RoutePublicationKind::Payload { tag: Some(tag), .. } = ticket.kind() else {
                    panic!("expected logical payload");
                };
                let rejected = submit_logical(
                    &mut self.destination,
                    &DeterministicSignal::default(),
                    RouteIndex::new(0),
                    ticket.sequence(),
                    tag,
                    11,
                )
                .unwrap_err();
                self.rejected = Some(rejected.value);
                match rejected.cause {
                    InputError::Admission(cause) => Err(execution(cause)),
                    _ => panic!("expected route admission rejection"),
                }
            }
            fn invoke<S: SchedulerStorage, E: EffectPolicy<Permits = ()>>(
                &mut self,
                _: ReactionIndex,
                _: crate::execution::driver::CallbackAccess<'_, ()>,
                _: &Machine<'_, S, E>,
            ) -> CallbackOutcome {
                panic!("publication must precede another callback");
            }
            fn commands(&mut self) -> &mut [Option<Command>] {
                &mut []
            }
            fn release(&mut self, _: crate::storage::PayloadHandle) {
                panic!("source still owns its payload");
            }
            fn release_driver(&mut self) -> DriverRelease {
                DriverRelease::Complete
            }
        }
        let mut adapter = Adapter {
            destination,
            rejected: None,
        };
        let signal = DeterministicSignal::default();
        let error = Driver::new(NoClock)
            .step(&mut machine, &mut gate, &signal, &mut adapter)
            .unwrap_err();
        let expected = if matches!(case, SourceCase::Closed) {
            ExecutionError::Invocation
        } else {
            ExecutionError::Capacity {
                resource: "route admissions",
            }
        };
        assert_eq!(error, expected);
        assert_eq!(signal.failure(), Some(expected));
        assert_eq!(adapter.rejected, Some(11));
        assert!(machine.pending_publication().is_some());
        assert_eq!(
            pool.get(machine.port_value(PortIndex::new(0)).unwrap()),
            Ok(&11)
        );
        let mut releases = 0;
        for _ in 0..1000 {
            match machine.advance(&mut gate).unwrap() {
                Transition::Release(payload) => {
                    assert_eq!(pool.take(payload), Ok(11));
                    releases += 1;
                }
                Transition::Terminal(Terminal::Failed(cause)) => {
                    assert_eq!(cause, expected);
                    assert_eq!(releases, 1);
                    return;
                }
                _ => {}
            }
        }
        panic!("route failure did not settle");
    }
    submit_logical(
        &mut destination,
        &DeterministicSignal::default(),
        RouteIndex::new(0),
        publication.sequence(),
        Tag::new(Duration::from_nanos(50_000_005), 0),
        11,
    )
    .unwrap();
    assert_eq!(destination.outstanding(), 1);
    assert!(machine.pending_publication().is_some());
    machine.accept_publication(publication).unwrap();
    assert!(machine.pending_publication().is_none());
    for _ in 0..1000 {
        if machine.active_invocations() == 0 {
            break;
        }
        if let Transition::Release(handle) = machine.advance(&mut gate).unwrap() {
            pool.take(handle).unwrap();
        }
    }
    assert_eq!(machine.active_invocations(), 0);
    assert_eq!(destination.outstanding(), 1);
}

struct Registry<'i>(Option<RouteBinding<'i>>);
impl BindingRegistry for Registry<'_> {
    fn kind(&self, slot: BindingSlotIndex) -> Option<BindingKind> {
        BINDINGS.get(slot.as_u32() as usize).map(|row| row.kind())
    }
    fn route(&self, _: RouteIndex) -> Option<RouteBinding<'_>> {
        self.0.clone()
    }
}

#[test]
fn setup_rejects_missing_mismatched_and_payload_incompatible_route_bindings() {
    let routes = [route(RouteDirection::Outbound, 5)];
    let peers = [route(RouteDirection::Inbound, 5)];
    let peer = checked(&peers);
    let delayed = [route(RouteDirection::Inbound, 6)];
    let delayed = checked(&delayed);
    let bind = |index| RouteBinding::new::<u32, u32>(peer.enclave(), RouteIndex::new(index));
    assert!(bind(1).is_none());
    for invalid in [
        None,
        RouteBinding::new::<u32, u32>(delayed.enclave(), RouteIndex::new(0)),
        RouteBinding::new::<u32, u64>(peer.enclave(), RouteIndex::new(0)),
    ] {
        assert!(matches!(
            Prepared::new(checked(&routes), profile(), &Registry(invalid), false),
            Err(crate::error::SetupError::Route { .. })
        ));
    }
    assert!(Prepared::new(checked(&routes), profile(), &Registry(bind(0)), false).is_ok());
}

#[test]
fn route_setup_and_admission_reject_a_missing_companion() {
    let routes = [route(RouteDirection::Inbound, 5)];
    let checked = checked(&routes);
    let image = LocalScheduleView::new(checked.enclave().reborrow(), LOCAL).unwrap();
    let paired = peer_binding(route(RouteDirection::Outbound, 5));
    assert!(matches!(
        Prepared::new(image.reborrow(), profile(), &Registry(Some(paired)), false),
        Err(crate::error::SetupError::Route { .. })
    ));
    assert!(matches!(
        crate::execution::ingress::IngressBacking::<u32, 2, 1, 1>::new(image, profile().epoch),
        Err(ExecutionError::Invocation)
    ));
}

#[test]
fn route_publication_preserves_failure_and_generation_errors() {
    let routes = [route(RouteDirection::Inbound, 0)];
    let mut gate = IngressBacking::<u32, 2, 1, 1>::new(checked(&routes), profile().epoch).unwrap();
    let signal = DeterministicSignal::default();
    let guard = RouteGuard::reserve(
        &mut gate,
        &signal,
        RouteIndex::new(0),
        TimingDomain::Logical,
    )
    .unwrap();
    signal.latch(ExecutionError::Platform);
    let rejected = guard.publish(1, Ok(Tag::ZERO), 17).unwrap_err();
    assert_eq!(rejected.value, 17);
    assert_eq!(rejected.cause, InputError::Failed(ExecutionError::Platform));
    assert_eq!(gate.outstanding(), 0);

    let signal = DeterministicSignal::default();
    gate.with(|state| {
        for _ in state.slots.keys() {
            let reservation = state
                .reserve_entry(AcceptedState::ReservedRoute {
                    route: RouteIndex::new(0),
                    floor: None,
                })
                .unwrap();
            state.slots[reservation.id.slot].generation = u64::MAX;
            state.discard(reservation.id.slot).unwrap();
        }
    });
    let rejected =
        submit_logical(&mut gate, &signal, RouteIndex::new(0), 1, Tag::ZERO, 23).unwrap_err();
    assert_eq!(rejected.value, 23);
    assert_eq!(
        rejected.cause,
        InputError::Admission(AdmissionError::GenerationExhausted)
    );
    assert_eq!(gate.outstanding(), 0);
}

#[test]
fn a_cancelled_route_reservation_is_not_retired_twice() {
    let routes = [route(RouteDirection::Inbound, 0)];
    let mut gate = IngressBacking::<u32, 2, 1, 1>::new(checked(&routes), profile().epoch).unwrap();
    let signal = DeterministicSignal::default();
    let guard = RouteGuard::reserve(
        &mut gate,
        &signal,
        RouteIndex::new(0),
        TimingDomain::Logical,
    )
    .unwrap();
    guard.gate.with(|state| {
        state.replace(guard.reservation.unwrap().id.slot, None);
        *state.outstanding = 0;
    });
    let rejected = guard.publish(1, Ok(Tag::ZERO), 29).unwrap_err();
    assert_eq!(rejected.value, 29);
    assert_eq!(
        rejected.cause,
        InputError::Admission(AdmissionError::StaleIdentity)
    );
    assert_eq!(gate.outstanding(), 0);
    assert_eq!(signal.failure(), None);
}

#[test]
fn routed_ingress_keeps_exact_tags_and_control_capacity_when_payload_slots_fill() {
    let routes = [route(RouteDirection::Inbound, 5)];
    let mut gate = IngressBacking::<u32, 2, 1, 1>::new(checked(&routes), profile().epoch).unwrap();
    let signal = DeterministicSignal::default();
    let tag = Tag::new(Duration::from_nanos(12), 0);
    submit_logical(&mut gate, &signal, RouteIndex::new(0), 1, tag, 11).unwrap();
    submit_logical(&mut gate, &signal, RouteIndex::new(0), 2, tag, 22).unwrap();
    assert_eq!(gate.outstanding(), 2);
    assert!(submit_logical(&mut gate, &signal, RouteIndex::new(0), 3, tag, 33).is_err());
    publish_progress(
        &mut gate,
        &signal,
        RouteIndex::new(0),
        3,
        RouteProgress::Earliest(Tag::new(Duration::from_nanos(13), 0)),
    )
    .unwrap();
    let tags = gate.with(|state| {
        state
            .slots
            .values()
            .filter_map(|entry| match entry.state {
                Some(crate::sched::admission::AcceptedState::Staged { tag, .. }) => Some(tag),
                _ => None,
            })
            .collect::<std::vec::Vec<_>>()
    });
    assert_eq!(tags, [Tag::new(Duration::from_nanos(12), 0); 2]);
}

#[test]
fn same_tag_fanin_waits_for_both_sources_before_one_sink_observation() {
    let routes = [
        RouteImage::new(
            BoundaryId::new("left"),
            PortIndex::new(0),
            RouteDirection::Inbound,
            TimingDomain::Logical,
            0,
        ),
        RouteImage::new(
            BoundaryId::new("right"),
            PortIndex::new(1),
            RouteDirection::Inbound,
            TimingDomain::Logical,
            0,
        ),
    ];
    let ports = [
        PortImage::new(
            ScopeIndex::new(0),
            SliceRange::new(1, 1),
            BindingSlotIndex::new(2),
        ),
        PortImage::new(
            ScopeIndex::new(0),
            SliceRange::new(2, 1),
            BindingSlotIndex::new(2),
        ),
    ];
    let triggers = [const { LevelReactionImage::new(0, ReactionIndex::new(0)) }; 3];
    let image = EnclaveImage {
        ports: TinyMapRef::from_slice(&ports),
        routes: TinyMapRef::from_slice(&routes),
        required_bindings: TinyMapRef::from_slice(&BINDINGS),
        timer_startup_actions: &[],
        reaction_triggers: &triggers,
        ..IMAGE.clone()
    };
    let view = LocalScheduleView::new(EnclaveImageView::new(image).unwrap(), LOCAL)
        .unwrap()
        .with_routes(LocalRouteScheduleImage {
            routes: TinyMapRef::from_slice(&ROWS),
            actions: &ACTION_KEYS,
            upstream: &[],
            reactions: &REACTION_KEYS,
            reactors: &REACTOR_KEYS,
        })
        .unwrap();
    struct Peers;
    impl BindingRegistry for Peers {
        fn kind(&self, slot: BindingSlotIndex) -> Option<BindingKind> {
            Registry(None).kind(slot)
        }
        fn route(&self, route: RouteIndex) -> Option<RouteBinding<'_>> {
            Some(peer_binding(RouteImage::new(
                BoundaryId::new(if route == RouteIndex::new(0) {
                    "left"
                } else {
                    "right"
                }),
                PortIndex::new(0),
                RouteDirection::Outbound,
                TimingDomain::Logical,
                0,
            )))
        }
    }
    let (mut machine, mut gate) = route_machine::<2>(view, &Peers);
    let signal = DeterministicSignal::default();
    let mut values = values::<4>();
    submit_logical(&mut gate, &signal, RouteIndex::new(0), 1, Tag::ZERO, 1).unwrap();
    publish_progress(
        &mut gate,
        &signal,
        RouteIndex::new(0),
        2,
        RouteProgress::Earliest(Tag::new(Duration::ZERO, 1)),
    )
    .unwrap();
    for _ in 0..300 {
        if let Some(claim) = Claim::take(&mut gate, &signal).unwrap() {
            claim.transfer(&mut machine, &mut values).unwrap();
        }
        assert!(
            !matches!(machine.advance(&mut gate).unwrap(), Transition::Dispatch(_)),
            "sink ran before the second source excluded this tag"
        );
    }
    submit_logical(&mut gate, &signal, RouteIndex::new(1), 1, Tag::ZERO, 2).unwrap();
    publish_progress(
        &mut gate,
        &signal,
        RouteIndex::new(1),
        2,
        RouteProgress::Earliest(Tag::new(Duration::ZERO, 1)),
    )
    .unwrap();
    let mut observed = std::vec::Vec::new();
    for _ in 0..600 {
        if let Some(claim) = Claim::take(&mut gate, &signal).unwrap() {
            claim.transfer(&mut machine, &mut values).unwrap();
        }
        match machine.advance(&mut gate).unwrap() {
            Transition::Dispatch(invocation) => {
                observed.push((
                    *values
                        .get(machine.port_value(PortIndex::new(0)).unwrap())
                        .unwrap(),
                    *values
                        .get(machine.port_value(PortIndex::new(1)).unwrap())
                        .unwrap(),
                ));
                machine.complete(invocation, body(&mut [])).unwrap();
            }
            Transition::Release(payload) => {
                values.take(payload).unwrap();
            }
            _ => {}
        }
    }
    assert_eq!(observed, [(1, 2)]);
}

#[test]
fn deployment_stop_waits_for_inbound_route_settlement_before_retirement() {
    let routes = [route(RouteDirection::Inbound, 0)];
    let registry = Registry(Some(peer_binding(route(RouteDirection::Outbound, 0))));
    let (mut machine, mut gate) = route_machine::<1>(checked(&routes), &registry);
    machine.delegate_lifecycle();
    gate.close_external().unwrap();
    machine
        .install_stop_tag(&mut gate, Tag::ZERO, false)
        .unwrap();
    for _ in 0..500 {
        match machine.advance(&mut gate).unwrap() {
            Transition::Terminal(_) => panic!("destination retired before its source sealed"),
            Transition::Dispatch(ticket) => machine.complete(ticket, body(&mut [])).unwrap(),
            _ => {}
        }
    }
    publish_progress(
        &mut gate,
        &DeterministicSignal::default(),
        RouteIndex::new(0),
        1,
        RouteProgress::Sealed,
    )
    .unwrap();
    for _ in 0..500 {
        if matches!(
            machine.advance(&mut gate).unwrap(),
            Transition::Terminal(Terminal::Graceful)
        ) {
            return;
        }
    }
    panic!("sealed destination did not retire");
}

#[test]
fn graceful_stop_rechecks_route_selection_after_concurrent_source_seal() {
    // Publish at each bounded selection/proof boundary, including after a blocked route check.
    for seal_after in 0..80 {
        owed_route_before_stop(seal_after);
    }
}

fn owed_route_before_stop(seal_after: usize) {
    let routes = [route(RouteDirection::Inbound, 0)];
    let registry = Registry(Some(peer_binding(route(RouteDirection::Outbound, 0))));
    let (mut machine, mut gate) = route_machine::<1>(checked(&routes), &registry);
    machine.delegate_lifecycle();
    machine
        .install_stop_tag(&mut gate, Tag::new(Duration::from_nanos(10), 0), false)
        .unwrap();
    for _ in 0..500 {
        let _ = machine.advance(&mut gate).unwrap();
    }
    let signal = DeterministicSignal::default();
    submit_logical(
        &mut gate,
        &signal,
        RouteIndex::new(0),
        1,
        Tag::new(Duration::from_nanos(5), 0),
        23,
    )
    .unwrap();
    let mut values = values::<1>();
    Claim::take(&mut gate, &signal)
        .unwrap()
        .unwrap()
        .transfer(&mut machine, &mut values)
        .unwrap();
    for _ in 0..seal_after {
        assert!(
            !matches!(
                machine.advance(&mut gate).unwrap(),
                Transition::Dispatch(_) | Transition::Terminal(_)
            ),
            "unknown source progress cannot authorize dispatch or retirement"
        );
    }
    publish_progress(
        &mut gate,
        &signal,
        RouteIndex::new(0),
        2,
        RouteProgress::Sealed,
    )
    .unwrap();
    let mut seen = 0;
    for _ in 0..500 {
        match machine.advance(&mut gate).unwrap() {
            Transition::Pending(_) => {
                panic!("source seal after turn {seal_after} left an obsolete wait")
            }
            Transition::Dispatch(ticket) => {
                assert_eq!(ticket.tag(), Tag::new(Duration::from_nanos(5), 0));
                assert_eq!(
                    *values
                        .get(machine.port_value(PortIndex::new(0)).unwrap())
                        .unwrap(),
                    23
                );
                seen += 1;
                machine.complete(ticket, body(&mut [])).unwrap();
            }
            Transition::Release(payload) => {
                values.take(payload).unwrap();
            }
            Transition::Terminal(Terminal::Graceful) => {
                assert_eq!(seen, 1);
                return;
            }
            _ => {}
        }
    }
    panic!("owed route prevented graceful completion");
}
