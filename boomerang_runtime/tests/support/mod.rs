//! Shared portable acceptance scenarios with fixed traces and optional operation measurement.
#![allow(dead_code)]
use boomerang_runtime::{
    execution::{
        driver::{Driver, DriverStep, ExecutionPolicy, NoClock},
        failure::DeterministicSignal,
        invocation::*,
        setup::*,
    },
    sched::{admission::*, effects::*, lifecycle::*, machine::*},
    storage::{scheduler::*, *},
    time::*,
};
use boomerang_runtime_types::image::*;
use core::time::Duration;
use tinymap::{SliceRange, TinyMapRef};
#[path = "../../src/test_support/images.rs"]
pub mod images;
#[path = "../../src/test_support/modal_images.rs"]
mod modal_images;
pub mod routes;
/// A measurement boundary around an actual runtime operation.
pub trait Meter {
    /// Executes one operation after fixture setup.
    fn measure<R>(&mut self, operation: impl FnOnce() -> R) -> R;
}
/// A consumer without allocation instrumentation.
pub struct Unmeasured;
impl Meter for Unmeasured {
    /// Executes the runtime operation without allocation instrumentation.
    fn measure<R>(&mut self, operation: impl FnOnce() -> R) -> R {
        operation()
    }
}
/// Selected bounded deferred policy for the portable acceptance scenarios.
#[cfg(feature = "deferred-effects")]
type Selected = BoundedDeferred<2, 2>;
/// Selected direct-only policy for the portable acceptance scenarios.
#[cfg(not(feature = "deferred-effects"))]
type Selected = NoDeferred;
/// Constructs the effect policy selected by the portable consumer's feature profile.
fn selected(image: &LocalScheduleView<'_>) -> Selected {
    #[cfg(feature = "deferred-effects")]
    {
        BoundedDeferred::new(image.local().capacities, images::profile().epoch).unwrap()
    }
    #[cfg(not(feature = "deferred-effects"))]
    {
        let _ = image;
        NoDeferred
    }
}
/// Fixed-capacity callback trace for the independent portable consumer.
struct Trace {
    /// Fixed trace of startup and timer invocation tags.
    tags: [Tag; 3],
    /// Presence of the first two actions at dispatch.
    presence: [[bool; 2]; 3],
    /// Number of callback tags recorded in the fixed trace.
    len: usize,
    /// Empty callback journal used by the portable timer trace.
    commands: [Option<Command>; 0],
}
impl<P> boomerang_runtime::execution::driver::Bindings<P> for Trace {
    /// Records the selected reaction and its logical tag without staging commands.
    fn invoke<S: SchedulerStorage, E: EffectPolicy<Permits = P>>(
        &mut self,
        _: ReactionIndex,
        access: boomerang_runtime::execution::driver::CallbackAccess<'_, P>,
        machine: &Machine<'_, S, E>,
    ) -> CallbackOutcome {
        if self.len < 3 {
            self.presence[self.len] =
                [0, 1].map(|id| machine.action_present(ActionIndex::new(id), access.tag()));
            self.tags[self.len] = access.tag();
            self.len += 1;
        }
        CallbackOutcome::unit()
    }
    /// Borrows the empty callback command journal for report application.
    fn commands(&mut self) -> &mut [Option<Command>] {
        &mut self.commands
    }
    /// Rejects unexpected payload release in this unit-valued fixture.
    fn release(&mut self, _: PayloadHandle) {
        panic!("unexpected payload");
    }
    /// Returns the scripted nonblocking driver-release outcome.
    fn release_driver(&mut self) -> DriverRelease {
        DriverRelease::Complete
    }
}
/// Runs startup at zero and timer invocations at five and ten nanoseconds.
pub fn startup_timer_trace(meter: &mut impl Meter) -> [Tag; 3] {
    let actions = [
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
            ActionTiming::Timer {
                period_nanos: Some(5),
            },
            SliceRange::new(1, 1),
            None,
        ),
    ];
    let triggers = [LevelReactionImage::new(0, ReactionIndex::new(0)); 2];
    let startup = [TimerStartupImage::new(ActionIndex::new(0), 0)];
    let timer = [TimerStartupImage::new(ActionIndex::new(1), 5)];
    let bounds = StorageBounds::new(1, 2, 1, 0, 0, 0);
    let enclave = EnclaveImageView::new(EnclaveImage {
        actions: TinyMapRef::from_slice(&actions),
        reaction_triggers: &triggers,
        startup_actions: &startup,
        timer_startup_actions: &timer,
        storage_bounds: &bounds,
        ..images::IMAGE.clone()
    })
    .unwrap();
    let ranges = [SliceRange::new(0, 1); 2];
    let image = LocalScheduleView::new(
        enclave,
        LocalScheduleImage {
            action_dependants: TinyMapRef::from_slice(&ranges),
            ..images::LOCAL
        },
    )
    .unwrap();
    let options = images::profile();
    let effects = selected(&image);
    let mut gate = DeterministicGate::<8, 8>::new(image.reborrow(), options.epoch).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(&image).unwrap();
    let mut machine = Machine::new(
        Prepared::new(
            image,
            options,
            &images::Bindings,
            cfg!(feature = "deferred-effects"),
        )
        .unwrap(),
        storage,
        effects,
    )
    .unwrap();
    let mut driver = Driver::new(NoClock);
    let signal = DeterministicSignal::default();
    let mut trace = Trace {
        tags: [Tag::ZERO; 3],
        presence: [[false; 2]; 3],
        len: 0,
        commands: [],
    };
    for _ in 0..10000 {
        meter
            .measure(|| driver.step(&mut machine, &mut gate, &signal, &mut trace))
            .unwrap();
        if trace.len == 3 {
            break;
        }
    }
    assert_eq!(trace.len, 3);
    assert_eq!(
        trace.presence,
        [[true, false], [false, true], [false, true]]
    );
    assert_eq!(trace.tags.map(|t| t.offset().as_nanos()), [0, 5, 10]);
    meter
        .measure(|| machine.request_stop(StopRequest::Abort))
        .unwrap();
    for _ in 0..10000 {
        if matches!(
            meter
                .measure(|| driver.step(&mut machine, &mut gate, &signal, &mut trace))
                .unwrap(),
            DriverStep::Terminal(Terminal::Aborted)
        ) {
            return trace.tags;
        }
    }
    panic!("portable abort did not finish");
}
/// Executes native admission with a move-only value and releases it once.
pub fn move_only_admission(meter: &mut impl Meter) {
    /// Concrete test payload without cloning or serialization support.
    #[derive(Debug)]
    struct MoveOnly(#[doc = "Concrete payload value transferred through native admission."] u32);
    let image = images::native();
    let options = images::profile();
    let effects = selected(&image);
    let mut gate = DeterministicGate::<8, 8>::new(image.reborrow(), options.epoch).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(&image).unwrap();
    let mut machine = Machine::new(
        Prepared::new(
            image,
            options,
            &images::NativeBindings,
            cfg!(feature = "deferred-effects"),
        )
        .unwrap(),
        storage,
        effects,
    )
    .unwrap();
    let mut pool = PayloadPool::new(
        options.epoch,
        inline_table::<PayloadSlot, _, 1>(1, |_| Slot::default()).unwrap(),
    )
    .unwrap();
    let payload = pool.insert(MoveOnly(42)).unwrap();
    let reservation = meter.measure(|| gate.reserve(ActionIndex::new(0))).unwrap();
    let capture = ClockSample {
        epoch: options.epoch,
        elapsed: Duration::from_nanos(2),
    };
    meter
        .measure(|| {
            gate.publish(
                reservation,
                NativeInput {
                    action: ActionIndex::new(0),
                    capture,
                    payload,
                },
            )
        })
        .unwrap();
    let mut calls = 0;
    let mut releases = 0;
    for _ in 0..10000 {
        match meter.measure(|| machine.advance(&mut gate)).unwrap() {
            Transition::Dispatch(ticket) => {
                calls += 1;
                assert_eq!(
                    pool.get(machine.action_value(ActionIndex::new(0)).unwrap())
                        .unwrap()
                        .0,
                    42
                );
                meter
                    .measure(|| {
                        machine.complete(
                            ticket,
                            InvocationReport {
                                actual: ActualInvocation::Body,
                                effect: OutputOutcome::NotReported,
                                commands: &mut [],
                            },
                        )
                    })
                    .unwrap();
                meter
                    .measure(|| {
                        machine.request_stop(StopRequest::Graceful {
                            delay: Duration::ZERO,
                        })
                    })
                    .unwrap();
            }
            Transition::Release(payload) => {
                assert_eq!(meter.measure(|| pool.take(payload)).unwrap().0, 42);
                releases += 1;
            }
            Transition::Terminal(Terminal::Graceful) => {
                assert_eq!((calls, releases), (1, 1));
                return;
            }
            _ => {}
        }
    }
    panic!("move-only scenario did not finish");
}
/// Reuses the periodic reset trace through public admission and machine operations.
pub fn modal_reset(meter: &mut impl Meter) {
    let image = LocalScheduleView::new(
        EnclaveImageView::new(modal_images::periodic()).unwrap(),
        images::LOCAL,
    )
    .unwrap();
    let options = images::profile();
    let effects = selected(&image);
    let mut gate = DeterministicGate::<8, 8>::new(image.reborrow(), options.epoch).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(&image).unwrap();
    let mut machine = Machine::new(
        Prepared::new(
            image,
            options,
            &images::Bindings,
            cfg!(feature = "deferred-effects"),
        )
        .unwrap(),
        storage,
        effects,
    )
    .unwrap();
    let mut index = 0;
    for _ in 0..10000 {
        if let Transition::Dispatch(ticket) = meter.measure(|| machine.advance(&mut gate)).unwrap()
        {
            assert_eq!(ticket.tag().offset().as_nanos(), [5, 10, 12][index]);
            let mut commands = [if index == 0 {
                Some(Command::Mode(ModeEffectImage {
                    target: ModeIndex::new(0),
                    transition: TransitionKind::Reset,
                }))
            } else {
                None
            }];
            meter
                .measure(|| {
                    machine.complete(
                        ticket,
                        InvocationReport {
                            actual: ActualInvocation::Body,
                            effect: OutputOutcome::NotReported,
                            commands: &mut commands,
                        },
                    )
                })
                .unwrap();
            index += 1;
            if index == 3 {
                return;
            }
        }
    }
    panic!("modal reset trace did not finish");
}

/// Proves reactor scope while one deferred external operation remains unresolved.
#[cfg(feature = "deferred-effects")]
pub fn deferred_scopes(meter: &mut impl Meter) {
    use boomerang_runtime::sched::progress::{Completion, CompletionScope};
    let base = images::two_native();
    let reactions = [base.enclave().reactions()[ReactionIndex::new(0)]
        .clone()
        .with_external_effect(true)];
    let descendants = [ScopeIndex::new(0), ScopeIndex::new(1)];
    let bounds = StorageBounds::new(2, 1, 1, 0, 0, 0);
    let enclave = EnclaveImageView::new(EnclaveImage {
        reactions: TinyMapRef::from_slice(&reactions),
        reactors: base.enclave().reactors(),
        scopes: base.enclave().scopes(),
        actions: base.enclave().actions(),
        required_bindings: base.enclave().required_bindings(),
        scope_descendants: &descendants,
        timer_startup_actions: &[],
        storage_bounds: &bounds,
        ..images::IMAGE.clone()
    })
    .unwrap();
    let policies = [ReactionPolicyImage {
        deferred_operations: 1,
        ..images::POLICY
    }];
    let image = LocalScheduleView::new(
        enclave,
        LocalScheduleImage {
            reactions: TinyMapRef::from_slice(&policies),
            capacities: LocalCapacityImage {
                deferred_operations: 2,
                acknowledgments: 2,
                ..images::CAPACITIES
            },
            ..images::LOCAL
        },
    )
    .unwrap();
    let options = ExecutionProfile {
        physical_mapping: true,
        ..images::profile()
    };
    let effects = BoundedDeferred::<2, 2>::new(image.local().capacities, options.epoch).unwrap();
    let mut gate = DeterministicGate::<8, 8>::new(image.reborrow(), options.epoch).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(&image).unwrap();
    let mut machine = Machine::new(
        Prepared::new(image, options, &images::NativeBindings, true).unwrap(),
        storage,
        effects,
    )
    .unwrap();
    let mut pool = PayloadPool::new(
        options.epoch,
        inline_table::<PayloadSlot, _, 1>(1, |_| Slot::default()).unwrap(),
    )
    .unwrap();
    let payload = pool.insert(1).unwrap();
    let reservation = meter.measure(|| gate.reserve(ActionIndex::new(0))).unwrap();
    meter
        .measure(|| {
            gate.publish(
                reservation,
                NativeInput {
                    action: ActionIndex::new(0),
                    capture: ClockSample {
                        epoch: options.epoch,
                        elapsed: Duration::ZERO,
                    },
                    payload,
                },
            )
        })
        .unwrap();
    meter
        .measure(|| {
            machine.observe_clock(ClockSample {
                epoch: options.epoch,
                elapsed: Duration::from_nanos(100),
            })
        })
        .unwrap();
    let mut ticket = loop {
        if let Transition::Dispatch(ticket) = meter.measure(|| machine.advance(&mut gate)).unwrap()
        {
            break ticket;
        }
    };
    let bound = ProgressBound::ThroughTag(ticket.tag());
    let operation = meter
        .measure(|| ticket.permits.submit(PermitIndex::new(0)))
        .unwrap();
    meter
        .measure(|| {
            machine.complete(
                ticket,
                InvocationReport {
                    actual: ActualInvocation::Body,
                    effect: OutputOutcome::Direct(DirectOutcome::Unchanged),
                    commands: &mut [],
                },
            )
        })
        .unwrap();
    for _ in 0..10000 {
        match meter.measure(|| machine.advance(&mut gate)).unwrap() {
            Transition::Release(payload) => {
                meter.measure(|| pool.take(payload)).unwrap();
            }
            Transition::Pending(_) => break,
            _ => {}
        }
    }
    assert_eq!(
        meter.measure(|| machine.completion(CompletionScope::Reactor(ReactorIndex::new(0)), bound)),
        Completion::Pending
    );
    assert_eq!(
        meter.measure(|| machine.completion(CompletionScope::Reactor(ReactorIndex::new(1)), bound)),
        Completion::Complete
    );
    meter
        .measure(|| {
            machine.request_stop(StopRequest::Graceful {
                delay: Duration::ZERO,
            })
        })
        .unwrap();
    for _ in 0..10000 {
        if machine.needs_driver_release() {
            break;
        }
        meter.measure(|| machine.advance(&mut gate)).unwrap();
    }
    assert!(machine.needs_driver_release());
    meter
        .measure(|| machine.acknowledge(operation, DeferredOutcome::Committed))
        .unwrap();
    meter
        .measure(|| machine.driver_release(DriverRelease::Complete))
        .unwrap();
    for _ in 0..10000 {
        if matches!(
            meter.measure(|| machine.advance(&mut gate)).unwrap(),
            Transition::Terminal(Terminal::Graceful)
        ) {
            assert_eq!(
                machine
                    .direct_effects(ReactorIndex::new(0))
                    .unwrap()
                    .commitments,
                1
            );
            assert_eq!(
                machine
                    .direct_effects(ReactorIndex::new(1))
                    .unwrap()
                    .commitments,
                0
            );
            return;
        }
    }
    panic!("deferred scoped stop did not finish");
}

/// Exercises width-two dispatch, callback execution, journal import, and retirement without allocation.
pub fn batch_trace(meter: &mut impl Meter) {
    use boomerang_runtime::execution::driver::BatchDriver;
    let image = images::batch();
    let prepared = Prepared::new(
        image.reborrow(),
        images::profile(),
        &images::Bindings,
        false,
    )
    .unwrap();
    let storage = InlineSchedulerStorage::<8, 8, 2>::new(&image).unwrap();
    let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
    let mut gate = DeterministicGate::<2, 8>::new(image, images::profile().epoch).unwrap();
    let signal = DeterministicSignal::default();
    let mut driver = meter.measure(|| BatchDriver::<_, (), 2, 4>::new(NoClock, 2).unwrap());
    let mut bindings = Trace {
        tags: [Tag::ZERO; 3],
        presence: [[false; 2]; 3],
        len: 0,
        commands: [],
    };
    for _ in 0..1024 {
        meter
            .measure(|| driver.step(&mut machine, &mut gate, &signal, &mut bindings))
            .unwrap();
        if machine.executed_invocations() == 2 && machine.active_invocations() == 0 {
            break;
        }
    }
    assert_eq!(machine.executed_invocations(), 2);
    assert_eq!(machine.active_invocations(), 0);
    assert_eq!(
        bindings.tags[..2],
        [Tag::new(Duration::from_millis(50), 0); 2]
    );
}

/// Alternate two immediate root actions. Each invocation checks its own trigger.
pub fn warmed_root_actions(meter: &mut impl Meter) {
    struct PingPong {
        ticks: u32,
        commands: [Option<Command>; 1],
    }
    impl<P> boomerang_runtime::execution::driver::Bindings<P> for PingPong {
        fn invoke<S: SchedulerStorage, E: EffectPolicy<Permits = P>>(
            &mut self,
            _: ReactionIndex,
            access: boomerang_runtime::execution::driver::CallbackAccess<'_, P>,
            machine: &Machine<'_, S, E>,
        ) -> CallbackOutcome {
            let tag = access.tag();
            assert_eq!(tag, Tag::new(Duration::ZERO, u64::from(self.ticks)));
            if self.ticks > 0 {
                let current = ActionIndex::new(1 + (self.ticks - 1) % 2);
                assert!(machine.action_present(current, tag));
            }
            self.commands[0] = Some(Command::Schedule {
                action: ActionIndex::new(1 + self.ticks % 2),
                delay: Duration::ZERO,
                payload: None,
            });
            self.ticks += 1;
            CallbackOutcome::unit()
        }
        fn commands(&mut self) -> &mut [Option<Command>] {
            &mut self.commands
        }
        fn release(&mut self, _: PayloadHandle) {
            panic!("unit action carried a payload");
        }
        fn release_driver(&mut self) -> DriverRelease {
            DriverRelease::Complete
        }
    }
    let required = [
        RequiredBindingImage::new(BindingSlotId::new("astate"), BindingKind::StateInitializer),
        RequiredBindingImage::new(BindingSlotId::new("breaction"), BindingKind::Reaction),
        RequiredBindingImage::new(BindingSlotId::new("ping"), BindingKind::Action),
        RequiredBindingImage::new(BindingSlotId::new("pong"), BindingKind::Action),
    ];
    struct Registry;
    impl BindingRegistry for Registry {
        fn kind(&self, slot: BindingSlotIndex) -> Option<BindingKind> {
            match slot.as_u32() {
                2 | 3 => Some(BindingKind::Action),
                _ => images::Bindings.kind(slot),
            }
        }
    }
    let action = |id| {
        ActionImage::new(
            ScopeIndex::new(0),
            ActionSlotIndex::new(id),
            ActionTiming::Standard {
                domain: TimingDomain::Logical,
                min_delay_nanos: 0,
            },
            SliceRange::new(id, 1),
            Some(BindingSlotIndex::new(id + 1)),
        )
    };
    let actions = [images::ACTIONS[0].clone(), action(1), action(2)];
    let targets = [ActionIndex::new(1), ActionIndex::new(2)];
    let reactions = [ReactionImage::new(
        ReactorIndex::new(0),
        ScopeIndex::new(0),
        0,
        BindingSlotIndex::new(1),
        SliceRange::new(0, 0),
        SliceRange::new(0, 0),
        SliceRange::new(0, 2),
        SliceRange::new(0, 0),
    )];
    let triggers = [LevelReactionImage::new(0, ReactionIndex::new(0)); 3];
    let start = [TimerStartupImage::new(ActionIndex::new(0), 0)];
    let bounds = StorageBounds::new(1, 3, 1, 0, 0, 0);
    let enclave = EnclaveImageView::new(EnclaveImage {
        required_bindings: TinyMapRef::from_slice(&required),
        actions: TinyMapRef::from_slice(&actions),
        reactions: TinyMapRef::from_slice(&reactions),
        reaction_actions: &targets,
        reaction_triggers: &triggers,
        startup_actions: &start,
        timer_startup_actions: &[],
        storage_bounds: &bounds,
        ..images::IMAGE.clone()
    })
    .unwrap();
    let ranges = [SliceRange::new(0, 1); 3];
    let image = LocalScheduleView::new(
        enclave,
        LocalScheduleImage {
            action_dependants: TinyMapRef::from_slice(&ranges),
            ..images::LOCAL
        },
    )
    .unwrap();
    let options = images::profile();
    let effects = selected(&image);
    let mut gate = DeterministicGate::<8, 8>::new(image.reborrow(), options.epoch).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(&image).unwrap();
    let mut machine = Machine::new(
        Prepared::new(
            image,
            options,
            &Registry,
            cfg!(feature = "deferred-effects"),
        )
        .unwrap(),
        storage,
        effects,
    )
    .unwrap();
    let mut driver = Driver::new(NoClock);
    let signal = DeterministicSignal::default();
    let mut bindings = PingPong {
        ticks: 0,
        commands: [None],
    };
    let mut advance = |target| {
        for _ in 0..target * 100 {
            driver
                .step(&mut machine, &mut gate, &signal, &mut bindings)
                .unwrap();
            if bindings.ticks == target {
                return;
            }
        }
        panic!("root actions failed to progress");
    };
    // Exclude the initial startup invocation and 4,096 warmup deliveries.
    advance(4097);
    meter.measure(|| advance(4097 + 1024));
}
