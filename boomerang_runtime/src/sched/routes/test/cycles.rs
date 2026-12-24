//! Controlled feedback, physical capture, and late graceful-stop traces.
use super::*;
use crate::{sched::lifecycle::StopRequest, time::ClockSample};

struct Pair(u64);
impl BindingRegistry for Pair {
    fn kind(&self, slot: BindingSlotIndex) -> Option<BindingKind> {
        Registry(None).kind(slot)
    }
    fn route(&self, key: RouteIndex) -> Option<RouteBinding<'_>> {
        Some(peer_binding(route(
            if key == RouteIndex::new(0) {
                RouteDirection::Outbound
            } else {
                RouteDirection::Inbound
            },
            self.0,
        )))
    }
}

#[test]
fn positive_delay_feedback_quiesces_without_an_emitted_value() {
    feedback(false);
}

#[test]
fn positive_delay_feedback_delivers_one_value_then_quiesces() {
    feedback(true);
}

fn feedback(emit: bool) {
    let routes = [
        route(RouteDirection::Inbound, 1),
        route(RouteDirection::Outbound, 1),
    ];
    let rows = [
        RouteDependencyImage {
            local_source: Some(RouteIndex::new(1)),
            ..DEPS
        },
        RouteDependencyImage {
            upstream: SliceRange::new(0, 1),
            ..DEPS
        },
    ];
    let starts = [TimerStartupImage::new(ActionIndex::new(0), 0)];
    let upstream = [RouteIndex::new(0)];
    let image = EnclaveImage {
        routes: TinyMapRef::from_slice(&routes),
        ports: TinyMapRef::from_slice(&PORTS),
        reactions: TinyMapRef::from_slice(&ROUTE_REACTIONS),
        reaction_effect_ports: &PORT_KEYS,
        required_bindings: TinyMapRef::from_slice(&BINDINGS),
        timer_startup_actions: &starts,
        ..IMAGE.clone()
    };
    let view = LocalScheduleView::new(EnclaveImageView::new(image).unwrap(), LOCAL)
        .unwrap()
        .with_routes(LocalRouteScheduleImage {
            routes: TinyMapRef::from_slice(&rows),
            upstream: &upstream,
            actions: &ACTION_KEYS,
            reactions: &REACTION_KEYS,
            reactors: &REACTOR_KEYS,
        })
        .unwrap();
    let (mut machine, mut gate) = route_machine::<2>(view, &Pair(1));
    let signal = DeterministicSignal::default();
    let mut values = values::<8>();
    let mut observations = std::vec::Vec::new();
    let mut sealed = false;
    let mut idle = false;
    for _ in 0..4000 {
        if let Some(claim) = Claim::take(&mut gate, &signal).unwrap() {
            claim.transfer(&mut machine, &mut values).unwrap();
        }
        match machine.advance(&mut gate).unwrap() {
            Transition::Dispatch(invocation) => {
                let first = observations.is_empty();
                let value = machine
                    .port_value(PortIndex::new(0))
                    .map(|handle| *values.get(handle).unwrap());
                observations.push((invocation.tag(), value));
                let mut commands = [if emit && first {
                    Some(Command::SetPort {
                        port: PortIndex::new(0),
                        payload: values.insert(37).unwrap(),
                    })
                } else {
                    None
                }];
                machine.complete(invocation, body(&mut commands)).unwrap();
            }
            Transition::Publish(ticket) => {
                match ticket.kind() {
                    RoutePublicationKind::Payload {
                        port,
                        tag: Some(tag),
                    } => submit_logical(
                        &mut gate,
                        &signal,
                        RouteIndex::new(0),
                        ticket.sequence(),
                        tag,
                        *values.get(machine.port_value(port).unwrap()).unwrap(),
                    )
                    .unwrap(),
                    RoutePublicationKind::Progress(progress) => {
                        sealed |= progress == RouteProgress::Sealed;
                        publish_progress(
                            &mut gate,
                            &signal,
                            RouteIndex::new(0),
                            ticket.sequence(),
                            progress,
                        )
                        .unwrap();
                    }
                    _ => panic!("logical fixture produced physical publication"),
                }
                machine.accept_publication(ticket).unwrap();
            }
            Transition::Release(payload) => {
                values.take(payload).unwrap();
            }
            Transition::Pending(_) if sealed => {
                idle = true;
                break;
            }
            _ => {}
        }
    }
    let expected = if emit {
        std::vec![
            (Tag::ZERO, None),
            (Tag::new(Duration::from_nanos(1), 0), Some(37))
        ]
    } else {
        std::vec![(Tag::ZERO, None)]
    };
    assert_eq!(observations, expected);
    assert!(idle && sealed);
    assert_eq!(gate.outstanding(), 0);
}

#[test]
fn physical_route_reserves_before_capture_and_applies_delay_once() {
    struct Clock(u32);
    impl crate::execution::timing::Clock for Clock {
        fn sample(&mut self) -> Result<ClockSample, ExecutionError> {
            self.0 += 1;
            Ok(ClockSample {
                epoch: profile().epoch,
                elapsed: Duration::from_nanos(7),
            })
        }
    }
    let routes = [RouteImage::new(
        BoundaryId::new("pipe"),
        PortIndex::new(0),
        RouteDirection::Inbound,
        TimingDomain::Physical,
        5,
    )];
    let mut gate = IngressBacking::<u32, 2, 8, 1>::new(checked(&routes), profile().epoch).unwrap();
    let signal = DeterministicSignal::default();
    let mut clock = Clock(0);
    submit_physical(&mut gate, &signal, RouteIndex::new(0), 1, &mut clock, 1).unwrap();
    submit_physical(&mut gate, &signal, RouteIndex::new(0), 2, &mut clock, 2).unwrap();
    let rejected =
        submit_physical(&mut gate, &signal, RouteIndex::new(0), 3, &mut clock, 3).unwrap_err();
    assert_eq!(rejected.value, 3);
    assert_eq!(clock.0, 2);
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
    assert_eq!(
        tags,
        [
            Tag::new(Duration::from_nanos(12), 0),
            Tag::new(Duration::from_nanos(12), 1)
        ]
    );
    assert!(publish_progress(
        &mut gate,
        &signal,
        RouteIndex::new(0),
        4,
        RouteProgress::Sealed
    )
    .is_err());
}

#[test]
fn late_graceful_request_respects_announced_source_floor_and_seals_after_shutdown() {
    let routes = [
        route(RouteDirection::Inbound, 5),
        route(RouteDirection::Outbound, 5),
    ];
    let rows = [
        DEPS,
        RouteDependencyImage {
            upstream: SliceRange::new(0, 1),
            shutdown: true,
            ..DEPS
        },
    ];
    let upstream = [RouteIndex::new(0)];
    let actions = [ActionImage::new(
        ScopeIndex::new(0),
        ActionSlotIndex::new(0),
        ActionTiming::Shutdown,
        SliceRange::new(0, 1),
        None,
    )];
    let shutdown = [LifecycleReactionImage::new(
        LevelReactionImage::new(0, ReactionIndex::new(0)),
        ActionIndex::new(0),
    )];
    let image = EnclaveImage {
        actions: TinyMapRef::from_slice(&actions),
        routes: TinyMapRef::from_slice(&routes),
        ports: TinyMapRef::from_slice(&PORTS),
        reactions: TinyMapRef::from_slice(&ROUTE_REACTIONS),
        reaction_effect_ports: &PORT_KEYS,
        required_bindings: TinyMapRef::from_slice(&BINDINGS),
        timer_startup_actions: &[],
        shutdown_reactions: &shutdown,
        shutdown_actions: &ACTION_KEYS,
        ..IMAGE.clone()
    };
    let view = LocalScheduleView::new(EnclaveImageView::new(image).unwrap(), LOCAL)
        .unwrap()
        .with_routes(LocalRouteScheduleImage {
            routes: TinyMapRef::from_slice(&rows),
            upstream: &upstream,
            actions: &ACTION_KEYS,
            reactions: &REACTION_KEYS,
            reactors: &REACTOR_KEYS,
        })
        .unwrap();
    let (mut machine, mut gate) = route_machine::<2>(view, &Pair(5));
    let signal = DeterministicSignal::default();
    publish_progress(
        &mut gate,
        &signal,
        RouteIndex::new(0),
        1,
        RouteProgress::Earliest(Tag::new(Duration::from_nanos(100), 0)),
    )
    .unwrap();
    let mut announced = false;
    for _ in 0..1000 {
        if let Transition::Publish(ticket) = machine.advance(&mut gate).unwrap() {
            assert_eq!(
                ticket.kind(),
                RoutePublicationKind::Progress(RouteProgress::Earliest(Tag::new(
                    Duration::from_nanos(105),
                    0
                )))
            );
            machine.accept_publication(ticket).unwrap();
            announced = true;
            break;
        }
    }
    assert!(announced);
    assert_eq!(
        machine.route_source_floor(),
        Some(Tag::new(Duration::from_nanos(100), 0))
    );
    machine
        .request_stop(StopRequest::Graceful {
            delay: Duration::ZERO,
        })
        .unwrap();
    let mut values = values::<8>();
    let mut output = None;
    let mut sealed = false;
    let mut terminal = false;
    for _ in 0..2000 {
        match machine.advance(&mut gate).unwrap() {
            Transition::Dispatch(invocation) => {
                assert_eq!(invocation.tag(), Tag::new(Duration::from_nanos(100), 0));
                let mut commands = [Some(Command::SetPort {
                    port: PortIndex::new(0),
                    payload: values.insert(9).unwrap(),
                })];
                machine.complete(invocation, body(&mut commands)).unwrap();
            }
            Transition::Publish(ticket) => {
                match ticket.kind() {
                    RoutePublicationKind::Payload { tag, .. } => output = tag,
                    RoutePublicationKind::Progress(RouteProgress::Sealed) => sealed = true,
                    _ => {}
                }
                machine.accept_publication(ticket).unwrap();
            }
            Transition::Release(payload) => {
                values.take(payload).unwrap();
            }
            Transition::Terminal(_) => {
                terminal = true;
                break;
            }
            _ => {}
        }
    }
    assert_eq!(output, Some(Tag::new(Duration::from_nanos(105), 0)));
    assert!(terminal && sealed);
}

#[test]
fn routed_admission_bypasses_a_full_heap_of_future_events() {
    use crate::{
        sched::work::{Event, EventTarget},
        storage::scheduler::{EventQueue, SchedulerStorage},
    };
    let routes = [route(RouteDirection::Inbound, 0)];
    let options = ExecutionProfile {
        pacing: Pacing::Native,
        physical_mapping: true,
        ..profile()
    };
    let registry = Registry(Some(peer_binding(route(RouteDirection::Outbound, 0))));
    let prepared = Prepared::new(checked(&routes), options, &registry, false).unwrap();
    let mut gate =
        IngressBacking::<u32, 8, 8, 1>::new(prepared.image().reborrow(), options.epoch).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(prepared.image()).unwrap();
    let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
    let signal = DeterministicSignal::default();
    let mut values = values::<8>();
    machine
        .observe_clock(ClockSample {
            epoch: options.epoch,
            elapsed: Duration::from_nanos(7),
        })
        .unwrap();
    // An earlier route can still arrive during the timer's physical wait.
    let mut release = None;
    for _ in 0..1000 {
        match machine.advance(&mut gate).unwrap() {
            Transition::Pending(wait) => {
                release = wait.physical_release;
                break;
            }
            Transition::Dispatch(_) => panic!("reserved the future timer before release"),
            _ => {}
        }
    }
    assert_eq!(
        release.map(|sample| sample.elapsed),
        Some(Duration::from_millis(50))
    );
    for sequence in 1..8 {
        machine
            .storage
            .parts()
            .events
            .push(Event {
                tag: Tag::new(Duration::from_nanos(50_000_000 + sequence), 0),
                sequence,
                target: EventTarget::Action(ActionIndex::new(0)),
                payload: None,
                suspended: None,
                modal_revision: 0,
            })
            .unwrap();
    }
    submit_logical(
        &mut gate,
        &signal,
        RouteIndex::new(0),
        1,
        Tag::new(Duration::from_nanos(7), 3),
        37,
    )
    .unwrap();
    publish_progress(
        &mut gate,
        &signal,
        RouteIndex::new(0),
        2,
        RouteProgress::Sealed,
    )
    .unwrap();
    let mut observed = None;
    for _ in 0..1000 {
        if let Some(claim) = Claim::take(&mut gate, &signal).unwrap() {
            claim.transfer(&mut machine, &mut values).unwrap();
        }
        if let Transition::Dispatch(invocation) = machine.advance(&mut gate).unwrap() {
            observed = Some((
                invocation.tag(),
                *values
                    .get(machine.port_value(PortIndex::new(0)).unwrap())
                    .unwrap(),
            ));
            break;
        }
    }
    assert_eq!(observed, Some((Tag::new(Duration::from_nanos(7), 3), 37)));
    assert_eq!(gate.outstanding(), 0);
}
