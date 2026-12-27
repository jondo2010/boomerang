//! Retained Source-to-Sink publication across native Enclave workers.
//!
//! Factories bind prepared peer destinations before startup release.
//! These scenarios preserve a source publication through graceful stop until destination acceptance.
//! Lease tokens retain the concrete port payload while the shared runtime tracks route obligations.
use crate::test_support::images;
use crate::{
    DeploymentRunner, ExecutionOptions, HostedSignal, NativeClock, OwnedLeasePool,
    OwnedPayloadLease, SharedGate,
};
use boomerang_runtime::{
    error::ExecutionError,
    execution::{
        application::{ApplicationDefinition, DefinedResources, Enclave, IngressEnclave},
        driver::{Bindings, DriverStep},
        ingress::{IngressBacking, IngressBinding},
        invocation::{CallbackOutcome, Command},
        setup::BindingRegistry,
        timing::Clock,
    },
    sched::{
        admission::AdmissionExt,
        effects::EffectPolicy,
        lifecycle::{DriverRelease, StopRequest},
        machine::Machine,
        routes::{self, RouteBinding, RoutePublication, RoutePublicationKind},
    },
    storage::{
        inline_table,
        scheduler::{InlineSchedulerStorage, SchedulerStorage},
        InlineTable, PayloadHandle, PayloadPool, PayloadSlot, Slot,
    },
    time::{ClockSample, ExecutionEpoch, Tag},
};
use boomerang_runtime_types::image::*;
use std::{
    sync::{mpsc, Arc, Barrier, Mutex},
    time::Duration,
};
use tinymap::{SliceRange, TinyMapRef};

type Lease = OwnedPayloadLease<u32, 2>;
type Pool = PayloadPool<Lease, InlineTable<PayloadSlot, Slot<Lease>, 2>>;
type Gate = IngressBacking<'static, Lease, 2, 1, 1>;
static OUTBOUND: [RouteImage; 1] = [RouteImage::new(
    BoundaryId::new("pipe"),
    PortIndex::new(0),
    RouteDirection::Outbound,
    TimingDomain::Logical,
    0,
)];
static INBOUND: [RouteImage; 1] = [RouteImage::new(
    BoundaryId::new("pipe"),
    PortIndex::new(0),
    RouteDirection::Inbound,
    TimingDomain::Logical,
    0,
)];
static PHYSICAL_OUTBOUND: [RouteImage; 1] = [RouteImage::new(
    BoundaryId::new("pipe"),
    PortIndex::new(0),
    RouteDirection::Outbound,
    TimingDomain::Physical,
    0,
)];
static PHYSICAL_INBOUND: [RouteImage; 1] = [RouteImage::new(
    BoundaryId::new("pipe"),
    PortIndex::new(0),
    RouteDirection::Inbound,
    TimingDomain::Physical,
    0,
)];
static PORTS: [PortImage; 1] = [PortImage::new(
    ScopeIndex::new(0),
    SliceRange::new(0, 1),
    BindingSlotIndex::new(2),
)];
static PORT_KEYS: [PortIndex; 1] = [PortIndex::new(0)];
static REACTIONS: [ReactionImage; 1] = [ReactionImage::new(
    ReactorIndex::new(0),
    ScopeIndex::new(0),
    0,
    BindingSlotIndex::new(1),
    SliceRange::new(0, 0),
    SliceRange::new(0, 1),
    SliceRange::new(0, 0),
    SliceRange::new(0, 0),
)];
static BINDINGS: [RequiredBindingImage; 4] = [
    RequiredBindingImage::new(BindingSlotId::new("astate"), BindingKind::StateInitializer),
    RequiredBindingImage::new(BindingSlotId::new("breaction"), BindingKind::Reaction),
    RequiredBindingImage::new(BindingSlotId::new("cport"), BindingKind::Port),
    RequiredBindingImage::new(BindingSlotId::new("dnative"), BindingKind::Action),
];
static NATIVE_ACTIONS: [ActionImage; 2] = [
    ActionImage::new(
        ScopeIndex::new(0),
        ActionSlotIndex::new(0),
        ActionTiming::Timer { period_nanos: None },
        SliceRange::new(0, 1),
        None,
    ),
    ActionImage::new(
        ScopeIndex::new(0),
        ActionSlotIndex::new(1),
        ActionTiming::Standard {
            domain: TimingDomain::Physical,
            min_delay_nanos: 0,
        },
        SliceRange::new(1, 1),
        Some(BindingSlotIndex::new(3)),
    ),
];
static NATIVE_TRIGGERS: [LevelReactionImage; 2] =
    [LevelReactionImage::new(0, ReactionIndex::new(0)); 2];
static NATIVE_DEPENDANTS: [SliceRange<ReactorIndex>; 2] = [SliceRange::new(0, 1); 2];
static NATIVE_BOUNDS: StorageBounds = StorageBounds::new(1, 2, 1, 0, 0, 0);
static DEPENDENCIES: [RouteDependencyImage; 1] = [RouteDependencyImage {
    local_source: None,
    upstream: SliceRange::new(0, 0),
    shutdown: false,
    actions: SliceRange::new(0, 1),
    reactions: SliceRange::new(0, 1),
    reactors: SliceRange::new(0, 1),
}];
static ACTION_KEYS: [ActionIndex; 1] = [ActionIndex::new(0)];
static REACTION_KEYS: [ReactionIndex; 1] = [ReactionIndex::new(0)];
static REACTOR_KEYS: [ReactorIndex; 1] = [ReactorIndex::new(0)];
struct Routed<const SOURCE: bool, const PHYSICAL: bool = false, const NATIVE: bool = false>;
impl<const SOURCE: bool, const PHYSICAL: bool, const NATIVE: bool> BindingRegistry
    for Routed<SOURCE, PHYSICAL, NATIVE>
{
    fn kind(&self, slot: BindingSlotIndex) -> Option<BindingKind> {
        TinyMapRef::from_slice(&BINDINGS)
            .get(slot)
            .map(|row| row.kind())
    }
    fn route(&self, route: RouteIndex) -> Option<RouteBinding<'_>> {
        RouteBinding::new::<Lease, Lease>(
            &Routed::<false, PHYSICAL>::schedule().enclave().reborrow(),
            route,
        )
        .filter(|_| SOURCE)
        .or_else(|| {
            RouteBinding::new::<Lease, Lease>(Routed::<true, PHYSICAL>::schedule().enclave(), route)
        })
    }
}
impl<const SOURCE: bool, const PHYSICAL: bool, const NATIVE: bool> ApplicationDefinition
    for Routed<SOURCE, PHYSICAL, NATIVE>
{
    const REGISTRY: &'static Self = &Self;
    type Storage = InlineSchedulerStorage<8, 8>;
    type Gate = Gate;
    type Bindings = RoutedBody;
    const ALLOW_EXECUTE_LATE: bool = false;
    fn schedule() -> LocalScheduleView<'static> {
        let mut image = EnclaveImage {
            enclave_id: EnclaveId::new(if SOURCE { "source" } else { "destination" }),
            timer_startup_actions: if SOURCE { &images::STARTUPS } else { &[] },
            ports: TinyMapRef::from_slice(&PORTS),
            reactions: TinyMapRef::from_slice(&REACTIONS),
            reaction_effect_ports: &PORT_KEYS,
            required_bindings: TinyMapRef::from_slice(&BINDINGS[..3]),
            routes: TinyMapRef::from_slice(match (SOURCE, PHYSICAL) {
                (true, false) => &OUTBOUND,
                (false, false) => &INBOUND,
                (true, true) => &PHYSICAL_OUTBOUND,
                (false, true) => &PHYSICAL_INBOUND,
            }),
            ..images::IMAGE.clone()
        };
        let mut local = images::LOCAL;
        if NATIVE {
            image.actions = TinyMapRef::from_slice(&NATIVE_ACTIONS);
            image.reaction_triggers = &NATIVE_TRIGGERS;
            image.required_bindings = TinyMapRef::from_slice(&BINDINGS);
            image.storage_bounds = &NATIVE_BOUNDS;
            local.action_dependants = TinyMapRef::from_slice(&NATIVE_DEPENDANTS);
        }
        LocalScheduleView::new(EnclaveImageView::new(image).unwrap(), local)
            .unwrap()
            .with_routes(LocalRouteScheduleImage {
                routes: TinyMapRef::from_slice(&DEPENDENCIES),
                upstream: &[],
                actions: &ACTION_KEYS,
                reactions: &REACTION_KEYS,
                reactors: &REACTOR_KEYS,
            })
            .unwrap()
    }
    fn storage() -> Result<Self::Storage, ExecutionError> {
        InlineSchedulerStorage::new(&Self::schedule())
    }
    fn admission(
        local: LocalScheduleView<'static>,
        epoch: ExecutionEpoch,
    ) -> Result<Gate, ExecutionError> {
        IngressBacking::new(local, epoch)
    }
}
struct RoutedBody {
    pool: Pool,
    leases: OwnedLeasePool<u32, 2>,
    source: bool,
    destination: Option<(SharedGate<Gate>, HostedSignal)>,
    publication: Option<(mpsc::Sender<()>, Arc<Barrier>)>,
    seen: Arc<Mutex<Vec<(Tag, u32)>>>,
    commands: [Option<Command>; 1],
}
fn resources(epoch: ExecutionEpoch) -> Result<(Pool, OwnedLeasePool<u32, 2>), ExecutionError> {
    Ok((
        PayloadPool::new(epoch, inline_table(2, |_| Slot::default())?)?,
        OwnedLeasePool::new(epoch)?,
    ))
}
impl IngressBinding<Lease> for RoutedBody {
    fn insert_ingress(
        &mut self,
        _: ActionIndex,
        value: Lease,
    ) -> Result<PayloadHandle, (ExecutionError, Lease)> {
        self.pool.insert(value)
    }
    fn insert_route(
        &mut self,
        _: RouteIndex,
        value: Lease,
    ) -> Result<PayloadHandle, (ExecutionError, Lease)> {
        self.pool.insert(value)
    }
}
impl Bindings<()> for RoutedBody {
    fn invoke<S: SchedulerStorage, E: EffectPolicy<Permits = ()>>(
        &mut self,
        _: ReactionIndex,
        access: boomerang_runtime::execution::driver::CallbackAccess<'_, ()>,
        machine: &Machine<'_, S, E>,
    ) -> CallbackOutcome {
        if self.source {
            if let Some(payload) = machine.action_value(ActionIndex::new(1)) {
                let value = self.pool.get(payload).unwrap();
                self.seen.lock().unwrap().push((access.tag(), *value.get()));
                return CallbackOutcome::unit();
            }
            let value = self.leases.insert(19).unwrap();
            let payload = self.pool.insert(value).unwrap();
            self.commands[0] = Some(Command::SetPort {
                port: PortIndex::new(0),
                payload,
            });
        } else {
            let value = self
                .pool
                .get(
                    machine
                        .port_value(PortIndex::new(0))
                        .expect("route arrival precedes same-tag reader"),
                )
                .unwrap();
            self.seen.lock().unwrap().push((access.tag(), *value.get()));
        }
        CallbackOutcome::unit()
    }
    fn publish_route<S: SchedulerStorage, E: EffectPolicy<Permits = ()>, C: Clock>(
        &mut self,
        ticket: RoutePublication,
        machine: &Machine<'_, S, E>,
        clock: &mut C,
    ) -> Result<(), ExecutionError> {
        let (gate, signal) = self.destination.as_mut().unwrap();
        match ticket.kind() {
            RoutePublicationKind::Seal => {
                routes::seal_route(gate, signal, RouteIndex::new(0), ticket.sequence())
            }
            RoutePublicationKind::Payload { port, tag } => {
                assert_eq!(machine.pending_publication(), Some(ticket));
                assert_eq!(machine.active_invocations(), 1);
                if let Some((entered, held)) = self.publication.take() {
                    entered.send(()).unwrap();
                    held.wait();
                }
                let lease = self
                    .leases
                    .retain(self.pool.get(machine.port_value(port).unwrap()).unwrap())?;
                let accepted = if let Some(tag) = tag {
                    routes::submit_logical(
                        gate,
                        signal,
                        RouteIndex::new(0),
                        ticket.sequence(),
                        tag,
                        lease,
                    )
                } else {
                    routes::submit_physical(
                        gate,
                        signal,
                        RouteIndex::new(0),
                        ticket.sequence(),
                        clock,
                        lease,
                    )
                };
                accepted.map_err(|_| ExecutionError::Invocation)
            }
            RoutePublicationKind::Progress(progress) => routes::publish_progress(
                gate,
                signal,
                RouteIndex::new(0),
                ticket.sequence(),
                progress,
            ),
        }
    }
    fn commands(&mut self) -> &mut [Option<Command>] {
        &mut self.commands
    }
    fn release(&mut self, payload: PayloadHandle) {
        drop(self.pool.take(payload).unwrap());
    }
    fn release_driver(&mut self) -> DriverRelease {
        DriverRelease::Complete
    }
}

struct FixedClock(ClockSample);

impl Clock for FixedClock {
    fn sample(&mut self) -> Result<ClockSample, ExecutionError> {
        Ok(self.0)
    }
}

#[test]
fn native_input_is_admitted_between_callback_result_publication_turns() {
    use crate::ingress::inbox::Inbox;

    let mut profile = images::profile();
    profile.physical_mapping = true;
    let sample = |millis| ClockSample {
        epoch: profile.epoch,
        elapsed: Duration::from_millis(millis),
    };
    let signals = HostedSignal::group(2);
    let mut destination = DefinedResources::<Routed<false>>::prepare(profile)
        .unwrap()
        .map_gate(|gate| Ok(SharedGate::new(gate)))
        .unwrap()
        .initialize(FixedClock(sample(50)), signals[0].clone(), |_| {
            let (pool, leases) = resources(profile.epoch)?;
            Ok(RoutedBody {
                pool,
                leases,
                source: false,
                destination: None,
                publication: None,
                seen: Arc::default(),
                commands: [None],
            })
        })
        .unwrap();
    let mut destination_gate = destination.ingress();
    let mut sender = None;
    let mut source = DefinedResources::<Routed<true, false, true>>::prepare(profile)
        .unwrap()
        .map_gate(|gate| {
            let (inbox, input) = Inbox::new(
                SharedGate::new(gate),
                signals[1].clone(),
                Default::default(),
            );
            sender = Some(input);
            Ok(inbox)
        })
        .unwrap()
        .initialize(FixedClock(sample(50)), signals[1].clone(), |_| {
            let (pool, leases) = resources(profile.epoch)?;
            Ok(RoutedBody {
                pool,
                leases,
                source: true,
                destination: Some((destination_gate.clone(), signals[0].clone())),
                publication: None,
                seen: Arc::default(),
                commands: [None],
            })
        })
        .unwrap();
    let mut sender = sender.unwrap();
    let mut source_gate = sender.destination().0.clone();

    // The callback returned and the driver took its command. Route publication still owes work.
    for _ in 0..1000 {
        assert!(matches!(
            source.step_with_ingress().unwrap(),
            DriverStep::Continue
        ));
        if source.executed_invocations() == 1 {
            break;
        }
    }
    assert_eq!(source.executed_invocations(), 1);
    assert!(source.bindings().commands[0].is_none());
    assert_eq!(destination_gate.outstanding(), 0);
    assert!(source.idle_evidence().is_none());

    let input_values = OwnedLeasePool::<u32, 2>::new(profile.epoch).unwrap();
    for value in [71, 72] {
        assert!(sender
            .reserve(ActionIndex::new(1))
            .unwrap()
            .publish(sample(60), input_values.insert(value).unwrap())
            .is_ok());
    }
    assert_eq!(source_gate.outstanding(), 2);
    source.clock_mut().0 = sample(60);

    for _ in 0..1000 {
        assert!(matches!(
            source.step_with_ingress().unwrap(),
            DriverStep::Continue
        ));
        if destination_gate.outstanding() != 0 {
            break;
        }
    }
    assert_eq!(source.executed_invocations(), 1);
    assert_eq!(destination_gate.outstanding(), 1);

    for _ in 0..1000 {
        source.step_with_ingress().unwrap();
        destination.step_with_ingress().unwrap();
        if source.idle_evidence().is_some() && destination.idle_evidence().is_some() {
            break;
        }
    }
    assert!(source.idle_evidence().is_some());
    assert!(destination.idle_evidence().is_some());
    assert_eq!(source.executed_invocations(), 3);
    assert_eq!(destination.executed_invocations(), 1);
    assert_eq!(source_gate.outstanding(), 0);
    assert_eq!(destination_gate.outstanding(), 0);
    assert_eq!(
        *source.bindings().seen.lock().unwrap(),
        [
            (Tag::new(sample(60).elapsed, 0), 71),
            (Tag::new(sample(60).elapsed, 1), 72),
        ]
    );
    assert_eq!(
        *destination.bindings().seen.lock().unwrap(),
        [(Tag::new(sample(50).elapsed, 0), 19)]
    );
    let _reclaimed = [
        input_values.insert(81).unwrap(),
        input_values.insert(82).unwrap(),
    ];
}
#[test]
fn in_flight_source_publication_settles_after_external_admission_closes() {
    in_flight_source::<false>();
    in_flight_source::<true>();
}
fn in_flight_source<const PHYSICAL: bool>() {
    let mut profile = images::profile();
    profile.physical_mapping = PHYSICAL;
    let clock = NativeClock::new().bind(profile.epoch);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let observations = seen.clone();
    let mut runner = DeploymentRunner::new(ExecutionOptions::default());
    let inputs = runner
        .add_with_resources::<Routed<false, PHYSICAL>, _>(
            profile,
            clock.clone(),
            resources,
            move |_, (pool, leases)| {
                Ok(RoutedBody {
                    pool,
                    leases,
                    source: false,
                    destination: None,
                    publication: None,
                    seen: observations,
                    commands: [None],
                })
            },
        )
        .unwrap();
    let (entered, ready) = mpsc::channel();
    let release = Arc::new(Barrier::new(2));
    let held = release.clone();
    runner
        .add_with_resources::<Routed<true, PHYSICAL>, _>(
            profile,
            clock.clone(),
            resources,
            move |context, (pool, leases)| {
                Ok(RoutedBody {
                    pool,
                    leases,
                    source: true,
                    destination: Some(context.bind(&inputs)?),
                    publication: Some((entered, held)),
                    seen: Arc::new(Mutex::new(Vec::new())),
                    commands: [None],
                })
            },
        )
        .unwrap();
    let mut execution = super::launch(runner);
    ready.recv().unwrap();
    execution
        .stop(StopRequest::Graceful {
            delay: Duration::ZERO,
        })
        .unwrap();
    assert!(!execution.is_finished());
    release.wait();
    let report = execution.join();
    assert!(
        report.failure.is_none(),
        "physical={PHYSICAL}: {:?}",
        report.failure
    );
    assert!(report
        .workers
        .values()
        .all(|row| row.joined && row.execution.cleanup_complete));
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].1, 19);
    if !PHYSICAL {
        assert_eq!(seen[0].0, Tag::new(Duration::from_millis(50), 0));
    }
}
