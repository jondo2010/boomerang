use super::*;
use crate::{
    execution::failure::{DeterministicSignal, FailureSignal},
    sched::{admission::AdmissionExt, effects::NoDeferred, machine::Machine},
    storage::scheduler::InlineSchedulerStorage,
    test_support::images::{native, profile, NativeBindings},
    time::{ClockSample, ExecutionEpoch},
};
use core::time::Duration;

#[derive(Debug, PartialEq, Eq)]
struct Value(u32);

fn backing<const N: usize>() -> IngressBacking<'static, Value, N, 1> {
    let view = native();
    let mut local = *view.local();
    local.capacities.admissions = N as u32;
    IngressBacking::new(
        boomerang_runtime_types::image::LocalScheduleView::new(view.enclave().reborrow(), local)
            .unwrap(),
        ExecutionEpoch(1),
    )
    .unwrap()
}

struct Clock {
    samples: u32,
}
impl crate::execution::timing::Clock for Clock {
    fn sample(&mut self) -> Result<ClockSample, ExecutionError> {
        self.samples += 1;
        Ok(ClockSample {
            epoch: ExecutionEpoch(1),
            elapsed: Duration::from_nanos(7),
        })
    }
}

fn submit_value(
    gate: &mut impl IngressGate<Value = Value>,
    signal: &impl FailureSignal,
    value: u32,
) -> Result<(), InputRejection<Value>> {
    submit(
        gate,
        signal,
        ActionIndex::new(0),
        &mut Clock { samples: 0 },
        Value(value),
    )
}

#[test]
fn full_ingress_returns_non_clone_value_before_capture() {
    let mut gate = backing::<1>();
    let signal = DeterministicSignal::default();
    let reservation = gate.reserve(ActionIndex::new(0)).unwrap();
    let mut clock = Clock { samples: 0 };
    let rejected = submit(
        &mut gate,
        &signal,
        ActionIndex::new(0),
        &mut clock,
        Value(19),
    )
    .unwrap_err();
    assert_eq!(rejected.value, Value(19));
    assert_eq!(
        rejected.cause,
        InputError::Admission(AdmissionError::Capacity)
    );
    assert_eq!(clock.samples, 0);
    gate.cancel(reservation).unwrap();
    submit(
        &mut gate,
        &signal,
        ActionIndex::new(0),
        &mut clock,
        rejected.value,
    )
    .unwrap();
    assert_eq!(clock.samples, 1);
}

#[test]
fn reservation_unwind_releases_capacity_and_publishes_wake() {
    let mut gate = backing::<1>();
    let signal = DeterministicSignal::default();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _guard = ReservationGuard::reserve(&mut gate, &signal, ActionIndex::new(0)).unwrap();
        panic!("producer stopped before capture");
    }));
    assert!(result.is_err());
    assert!(signal.take_wake());
    assert!(gate.reserve(ActionIndex::new(0)).is_ok());
}

#[test]
fn closure_and_failure_return_the_original_value_without_capture() {
    let mut gate = backing::<1>();
    let signal = DeterministicSignal::default();
    gate.close().unwrap();
    let mut clock = Clock { samples: 0 };
    let rejected = submit(
        &mut gate,
        &signal,
        ActionIndex::new(0),
        &mut clock,
        Value(31),
    )
    .unwrap_err();
    assert_eq!(
        rejected.cause,
        InputError::Admission(AdmissionError::Closed)
    );
    signal.latch(ExecutionError::Platform);
    let rejected = submit(
        &mut gate,
        &signal,
        ActionIndex::new(0),
        &mut clock,
        rejected.value,
    )
    .unwrap_err();
    assert_eq!(rejected.cause, InputError::Failed(ExecutionError::Platform));
    assert_eq!(rejected.value, Value(31));
    assert_eq!(clock.samples, 0);
}

#[test]
fn invalid_capture_returns_ownership_and_releases_the_reservation() {
    let mut gate = backing::<1>();
    let signal = DeterministicSignal::default();
    let guard = ReservationGuard::reserve(&mut gate, &signal, ActionIndex::new(0)).unwrap();
    let rejected = guard
        .publish(
            ClockSample {
                epoch: ExecutionEpoch(2),
                elapsed: Duration::ZERO,
            },
            Value(23),
        )
        .unwrap_err();
    assert_eq!(rejected.value, Value(23));
    assert_eq!(
        rejected.cause,
        InputError::Admission(AdmissionError::StaleIdentity)
    );
    assert_eq!(gate.outstanding(), 0);
    assert!(signal.take_wake());
}

#[test]
fn claimed_input_retains_capacity_and_restores_without_reordering() {
    let mut gate = backing::<1>();
    let signal = DeterministicSignal::default();
    let mut clock = Clock { samples: 0 };
    submit(
        &mut gate,
        &signal,
        ActionIndex::new(0),
        &mut clock,
        Value(43),
    )
    .unwrap();
    let mut claimed = Claim::take(&mut gate, &signal).unwrap().unwrap();
    let value = claimed.value.take().unwrap();
    assert_eq!(claimed.gate.outstanding(), 1);
    assert_eq!(
        claimed.gate.reserve(ActionIndex::new(0)),
        Err(AdmissionError::Capacity)
    );
    claimed.restore(value).unwrap();
    let mut claimed = Claim::take(&mut gate, &signal).unwrap().unwrap();
    assert_eq!(claimed.value.take(), Some(Value(43)));
    assert_eq!(
        claimed.tag,
        crate::time::Tag::new(Duration::from_nanos(7), 0)
    );
}

fn native_machine() -> (
    Machine<'static, InlineSchedulerStorage<8, 8>, NoDeferred>,
    IngressBacking<'static, Value, 2, 1>,
) {
    use crate::execution::setup::Prepared;
    let image = native();
    let gate = IngressBacking::<Value, 2, 1>::new(image.reborrow(), profile().epoch).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(&image).unwrap();
    let machine = Machine::new(
        Prepared::new(image, profile(), &NativeBindings, false).unwrap(),
        storage,
        NoDeferred,
    )
    .unwrap();
    (machine, gate)
}

#[test]
fn staged_input_blocks_completion_and_later_machine_work() {
    use crate::{
        sched::{
            machine::Transition,
            progress::{Completion, CompletionScope},
        },
        storage::{inline_table, PayloadPool, PayloadSlot, Slot},
        time::{ProgressBound, Tag},
    };
    let (mut machine, mut gate) = native_machine();
    let signal = DeterministicSignal::default();
    submit_value(&mut gate, &signal, 7).unwrap();
    let mut pool = PayloadPool::new(
        profile().epoch,
        inline_table::<PayloadSlot, _, 1>(1, |_| Slot::default()).unwrap(),
    )
    .unwrap();
    let later = gate.reserve(ActionIndex::new(0)).unwrap();
    gate.publish(
        later,
        crate::sched::admission::NativeInput {
            action: ActionIndex::new(0),
            capture: ClockSample {
                epoch: profile().epoch,
                elapsed: Duration::from_nanos(10),
            },
            payload: pool.insert(Value(10)).unwrap(),
        },
    )
    .unwrap();
    let bound = ProgressBound::ThroughTag(Tag::new(Duration::from_nanos(7), 0));
    for _ in 0..1000 {
        assert!(!matches!(
            machine.advance(&mut gate).unwrap(),
            Transition::Dispatch(_) | Transition::Terminal(_)
        ));
    }
    assert_eq!(
        machine.completion(CompletionScope::Enclave, bound),
        Completion::Pending
    );
    let claim = Claim::take(&mut gate, &signal).unwrap().unwrap();
    for _ in 0..1000 {
        assert!(!matches!(
            machine.advance(claim.gate).unwrap(),
            Transition::Dispatch(_) | Transition::Terminal(_)
        ));
    }
    assert_eq!(
        machine.completion(CompletionScope::Enclave, bound),
        Completion::Pending
    );
    claim.restore(Value(7)).unwrap();
}

#[test]
fn graceful_stop_retains_staged_obligations_before_success() {
    use crate::sched::{lifecycle::StopRequest, machine::Transition};
    let (mut machine, mut gate) = native_machine();
    let signal = DeterministicSignal::default();
    submit_value(&mut gate, &signal, 7).unwrap();
    machine
        .request_stop(StopRequest::Graceful {
            delay: Duration::ZERO,
        })
        .unwrap();
    for _ in 0..1000 {
        assert!(
            !matches!(machine.advance(&mut gate).unwrap(), Transition::Terminal(_)),
            "staged input lost during shutdown"
        );
    }
    assert_eq!(gate.outstanding(), 1);
}

#[test]
fn rejected_machine_transfer_returns_the_payload_for_external_release() {
    use crate::{
        sched::machine::Transition,
        storage::{inline_table, PayloadPool, PayloadSlot, Slot},
    };
    let (mut machine, mut gate) = native_machine();
    let signal = DeterministicSignal::default();
    submit_value(&mut gate, &signal, 41).unwrap();
    let mut claim = Claim::take(&mut gate, &signal).unwrap().unwrap();
    let mut pool = PayloadPool::new(
        ExecutionEpoch(2),
        inline_table::<PayloadSlot, _, 1>(1, |_| Slot::default()).unwrap(),
    )
    .unwrap();
    let payload = pool.insert(claim.value.take().unwrap()).unwrap();
    assert_eq!(
        machine.commit_ingress(claim.gate, claim.reservation.unwrap(), payload),
        Err(ExecutionError::StaleIdentity)
    );
    let Transition::Release(payload) = machine.advance(claim.gate).unwrap() else {
        panic!("rejected transfer lost payload ownership")
    };
    assert_eq!(pool.take(payload), Ok(Value(41)));
}

struct TestGate<G>(std::sync::Arc<std::sync::Mutex<G>>);
impl<G> Clone for TestGate<G> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}
impl<G> TestGate<G> {
    fn new(gate: G) -> Self {
        Self(std::sync::Arc::new(std::sync::Mutex::new(gate)))
    }
}
impl<G: AdmissionGate> AdmissionGate for TestGate<G> {
    fn with<R>(&mut self, operation: impl FnOnce(&mut AdmissionState<'_>) -> R) -> R {
        self.0.lock().unwrap().with(operation)
    }
}
impl<G: IngressGate> IngressGate for TestGate<G> {
    type Value = G::Value;
    fn with_ingress<R>(
        &mut self,
        operation: impl FnOnce(
            &mut AdmissionState<'_>,
            &mut TinyMapMut<'_, AdmissionSlot, Option<Self::Value>>,
        ) -> R,
    ) -> R {
        self.0.lock().unwrap().with_ingress(operation)
    }
}
mod application {
    use super::*;
    use crate::{
        execution::{
            application::{instantiate, Application, ApplicationDefinition, IngressEnclave},
            driver::{Bindings, DriverStep, ExecutionPolicy},
            invocation::{CallbackOutcome, Command},
            setup::BindingRegistry,
        },
        sched::{
            effects::EffectPolicy,
            lifecycle::{DriverRelease, StopRequest},
            machine::{Machine, Terminal},
        },
        storage::{
            inline_table,
            scheduler::{InlineSchedulerStorage, SchedulerStorage},
            InlineTable, PayloadPool, PayloadSlot, Slot,
        },
        test_support::images::{profile, NativeBindings},
    };
    use boomerang_runtime_types::image::{
        BindingKind, BindingSlotIndex, LocalScheduleView, ReactionIndex,
    };
    use std::{cell::Cell, rc::Rc, vec::Vec};

    struct Definition<const QUOTA: u32 = 1, const PAYLOADS: usize = 1, const EVENTS: usize = 8>;
    impl<const QUOTA: u32, const PAYLOADS: usize, const EVENTS: usize> BindingRegistry
        for Definition<QUOTA, PAYLOADS, EVENTS>
    {
        fn kind(&self, slot: BindingSlotIndex) -> Option<BindingKind> {
            NativeBindings.kind(slot)
        }
    }
    impl<const QUOTA: u32, const PAYLOADS: usize, const EVENTS: usize> ApplicationDefinition
        for Definition<QUOTA, PAYLOADS, EVENTS>
    {
        const REGISTRY: &'static Self = &Self;
        type Storage = InlineSchedulerStorage<8, EVENTS>;
        type Gate = TestGate<IngressBacking<'static, Value, 2, 1>>;
        type Bindings = Worker<PAYLOADS>;
        const ALLOW_EXECUTE_LATE: bool = false;
        fn schedule() -> LocalScheduleView<'static> {
            let image = native();
            let mut local = *image.local();
            local.capacities.work_per_turn = QUOTA;
            local.capacities.events = EVENTS as u32;
            local.capacities.commands_per_invocation = 1;
            LocalScheduleView::new(image.enclave().reborrow(), local).unwrap()
        }
        fn storage() -> Result<Self::Storage, ExecutionError> {
            InlineSchedulerStorage::new(&Self::schedule())
        }
        fn admission(
            local: LocalScheduleView<'static>,
            epoch: ExecutionEpoch,
        ) -> Result<Self::Gate, ExecutionError> {
            Ok(TestGate::new(IngressBacking::new(local, epoch)?))
        }
    }
    struct Worker<const PAYLOADS: usize = 1> {
        pool: PayloadPool<Value, InlineTable<PayloadSlot, Slot<Value>, PAYLOADS>>,
        hold: Rc<Cell<bool>>,
        held: Option<PayloadHandle>,
        seen: Vec<u32>,
        shutdown_calls: usize,
        commands: [Option<Command>; 0],
    }
    impl<const PAYLOADS: usize> Worker<PAYLOADS> {
        fn new(epoch: ExecutionEpoch, hold: Rc<Cell<bool>>) -> Result<Self, ExecutionError> {
            let mut pool = PayloadPool::new(epoch, inline_table(PAYLOADS, |_| Slot::default())?)?;
            let held = if hold.get() {
                Some(pool.insert(Value(99)).unwrap())
            } else {
                None
            };
            Ok(Self {
                pool,
                hold,
                held,
                seen: Vec::new(),
                shutdown_calls: 0,
                commands: [],
            })
        }
    }
    impl<const PAYLOADS: usize> IngressBinding<Value> for Worker<PAYLOADS> {
        fn insert_ingress(
            &mut self,
            _: ActionIndex,
            value: Value,
        ) -> Result<PayloadHandle, (ExecutionError, Value)> {
            if !self.hold.get() {
                if let Some(held) = self.held.take() {
                    let _ = self.pool.take(held).unwrap();
                }
            }
            self.pool.insert(value)
        }
    }
    impl<const PAYLOADS: usize> Bindings<()> for Worker<PAYLOADS> {
        fn invoke<S: SchedulerStorage, E: EffectPolicy<Permits = ()>>(
            &mut self,
            selected: ReactionIndex,
            _: crate::execution::driver::CallbackAccess<'_, ()>,
            machine: &Machine<'_, S, E>,
        ) -> CallbackOutcome {
            if selected.as_u32() == 1 {
                self.shutdown_calls += 1;
                return CallbackOutcome::unit();
            }
            let payload = machine.action_value(ActionIndex::new(0)).unwrap();
            self.seen.push(self.pool.get(payload).unwrap().0);
            CallbackOutcome::unit()
        }
        fn commands(&mut self) -> &mut [Option<Command>] {
            &mut self.commands
        }
        fn release(&mut self, payload: PayloadHandle) {
            let _ = self.pool.take(payload).unwrap();
        }
        fn release_driver(&mut self) -> DriverRelease {
            DriverRelease::Complete
        }
    }

    #[test]
    fn earlier_input_progresses_when_future_events_fill_the_heap() {
        use crate::{
            execution::{driver::Driver, setup::Prepared},
            sched::{
                effects::NoDeferred,
                work::{Event, EventTarget},
            },
            storage::scheduler::EventQueue,
        };
        for (head, expected) in [(100, std::vec![7, 8, 100]), (7, std::vec![7, 8])] {
            let image = <Definition<1, 4, 1> as ApplicationDefinition>::schedule();
            let mut gate = TestGate::new(
                IngressBacking::<Value, 2, 1>::new(image.reborrow(), profile().epoch).unwrap(),
            );
            let storage = InlineSchedulerStorage::<8, 1>::new(&image).unwrap();
            let mut machine = Machine::new(
                Prepared::new(image, profile(), &NativeBindings, false).unwrap(),
                storage,
                NoDeferred,
            )
            .unwrap();
            let signal = DeterministicSignal::default();
            let mut worker = Worker::<4>::new(profile().epoch, Rc::new(Cell::new(false))).unwrap();
            machine
                .storage
                .parts()
                .events
                .push(Event {
                    tag: Tag::new(Duration::from_nanos(head), 0),
                    sequence: 0,
                    target: EventTarget::Action(ActionIndex::new(0)),
                    modal_revision: 0,
                    payload: Some(worker.pool.insert(Value(100)).unwrap()),
                    suspended: None,
                })
                .unwrap();
            let mut paused = gate.clone();
            let first_slot =
                ReservationGuard::reserve(&mut paused, &signal, ActionIndex::new(0)).unwrap();
            submit_value(&mut gate, &signal, 7).unwrap();
            first_slot
                .publish(
                    ClockSample {
                        epoch: profile().epoch,
                        elapsed: Duration::from_nanos(7),
                    },
                    Value(8),
                )
                .unwrap();
            let mut driver = Driver::new(Clock { samples: 0 });
            for _ in 0..1000 {
                if machine.can_transfer_ingress() {
                    if let Some(claim) = Claim::take(&mut gate, &signal).unwrap() {
                        claim
                            .transfer(&mut machine, &mut worker)
                            .expect("earlier input failed against the full future-event heap");
                    }
                }
                driver
                    .step(&mut machine, &mut gate, &signal, &mut worker)
                    .unwrap();
            }
            assert_eq!(worker.seen, expected);
            assert_eq!(gate.outstanding(), 0);
        }
    }

    #[test]
    fn direct_admission_delivery_retains_physical_release() {
        use crate::{
            execution::{driver::Driver, setup::Prepared},
            sched::{
                effects::NoDeferred,
                work::{Event, EventTarget},
            },
            storage::scheduler::EventQueue,
        };
        struct Manual(Duration);
        impl crate::execution::timing::Clock for Manual {
            fn sample(&mut self) -> Result<ClockSample, ExecutionError> {
                Ok(ClockSample {
                    epoch: profile().epoch,
                    elapsed: self.0,
                })
            }
        }
        let image = <Definition<1, 4, 1> as ApplicationDefinition>::schedule();
        let mut gate =
            IngressBacking::<Value, 2, 1>::new(image.reborrow(), profile().epoch).unwrap();
        let storage = InlineSchedulerStorage::<8, 1>::new(&image).unwrap();
        let mut options = profile();
        options.physical_mapping = true;
        options.pacing = crate::execution::setup::Pacing::Native;
        let mut machine = Machine::new(
            Prepared::new(image, options, &NativeBindings, false).unwrap(),
            storage,
            NoDeferred,
        )
        .unwrap();
        let signal = DeterministicSignal::default();
        let mut worker = Worker::<4>::new(profile().epoch, Rc::new(Cell::new(false))).unwrap();
        machine
            .storage
            .parts()
            .events
            .push(Event {
                tag: Tag::new(Duration::from_nanos(100), 0),
                sequence: 0,
                target: EventTarget::Action(ActionIndex::new(0)),
                modal_revision: 0,
                payload: Some(worker.pool.insert(Value(100)).unwrap()),
                suspended: None,
            })
            .unwrap();
        submit_value(&mut gate, &signal, 7).unwrap();
        Claim::take(&mut gate, &signal)
            .unwrap()
            .unwrap()
            .transfer(&mut machine, &mut worker)
            .unwrap();
        let mut driver = Driver::new(Manual(Duration::ZERO));
        for _ in 0..1000 {
            driver
                .step(&mut machine, &mut gate, &signal, &mut worker)
                .unwrap();
        }
        assert!(worker.seen.is_empty());
        driver.clock_mut().0 = Duration::from_nanos(7);
        signal.publish();
        for _ in 0..1000 {
            driver
                .step(&mut machine, &mut gate, &signal, &mut worker)
                .unwrap();
        }
        assert_eq!(worker.seen, [7]);
    }

    #[test]
    fn worker_pool_capacity_preserves_the_value_until_canonical_transfer() {
        let hold = Rc::new(Cell::new(true));
        let mut app = instantiate::<Definition, _, _>(
            profile(),
            Clock { samples: 0 },
            DeterministicSignal::default(),
            |initialization| Worker::new(initialization.epoch(), hold.clone()),
        )
        .unwrap();
        let mut ingress = app.ingress();
        submit_value(&mut ingress, app.signal(), 73).unwrap();
        for _ in 0..100 {
            app.step_with_ingress().unwrap();
        }
        assert_eq!(ingress.outstanding(), 1);
        assert!(app.bindings().seen.is_empty());
        hold.set(false);
        for _ in 0..1000 {
            app.step_with_ingress().unwrap();
        }
        assert_eq!(ingress.outstanding(), 0);
        assert_eq!(app.bindings().seen, [73]);
        app.stop(StopRequest::Graceful {
            delay: Duration::ZERO,
        })
        .unwrap();
        let terminal = (0..1000).find_map(|_| match app.step_with_ingress().unwrap() {
            DriverStep::Terminal(terminal) => Some(terminal),
            _ => None,
        });
        assert!(matches!(terminal, Some(Terminal::Graceful)));
    }

    #[test]
    fn capacity_retries_allow_earlier_work_to_release_the_worker_slot() {
        let mut app = instantiate::<Definition, _, _>(
            profile(),
            Clock { samples: 0 },
            DeterministicSignal::default(),
            |initialization| Worker::new(initialization.epoch(), Rc::new(Cell::new(false))),
        )
        .unwrap();
        let mut ingress = app.ingress();
        submit_value(&mut ingress, app.signal(), 13).unwrap();
        app.step_with_ingress().unwrap();
        submit_value(&mut ingress, app.signal(), 17).unwrap();
        for _ in 0..1000 {
            app.step_with_ingress().unwrap();
        }
        assert_eq!(app.bindings().seen, [13, 17]);
        assert_eq!(ingress.outstanding(), 0);
    }

    #[test]
    fn abort_clears_staging_without_worker_capacity_or_producer_drop() {
        let mut app = instantiate::<Definition, _, _>(
            profile(),
            Clock { samples: 0 },
            DeterministicSignal::default(),
            |initialization| Worker::new(initialization.epoch(), Rc::new(Cell::new(true))),
        )
        .unwrap();
        let mut producer = app.ingress();
        submit_value(&mut producer, app.signal(), 37).unwrap();
        app.stop(StopRequest::Abort).unwrap();
        let terminal = (0..1000).find_map(|_| match app.step_with_ingress().unwrap() {
            DriverStep::Terminal(terminal) => Some(terminal),
            _ => None,
        });
        assert!(
            matches!(terminal, Some(Terminal::Aborted)),
            "abort waits for staging capacity"
        );
        assert_eq!(producer.outstanding(), 0);
        assert!(producer.with_ingress(|_, values| values.values().all(Option::is_none)));
        assert!(app.bindings().seen.is_empty());
    }

    struct PublishAtInspection {
        signal: DeterministicSignal,
        gate: std::cell::RefCell<Option<<Definition as ApplicationDefinition>::Gate>>,
    }
    impl FailureSignal for PublishAtInspection {
        fn latch(&self, error: ExecutionError) {
            self.signal.latch(error);
        }
        fn failure(&self) -> Option<ExecutionError> {
            self.signal.failure()
        }
        fn token(&self) -> crate::execution::failure::WakeToken {
            if let Some(mut gate) = self.gate.borrow_mut().take() {
                submit_value(&mut gate, &self.signal, 83).unwrap();
            }
            self.signal.token()
        }
        fn publish(&self) {
            self.signal.publish();
        }
        fn register(
            &self,
            observed: crate::execution::failure::WakeToken,
        ) -> crate::execution::failure::WaitRegistration {
            self.signal.register(observed)
        }
        fn take_wake(&self) -> bool {
            self.signal.take_wake()
        }
    }

    #[test]
    fn publication_at_driver_inspection_cannot_park_an_untransferred_value() {
        let signal = PublishAtInspection {
            signal: DeterministicSignal::default(),
            gate: std::cell::RefCell::new(None),
        };
        let mut app = instantiate::<Definition<1024>, _, _>(
            profile(),
            Clock { samples: 0 },
            signal,
            |initialization| Worker::new(initialization.epoch(), Rc::new(Cell::new(false))),
        )
        .unwrap();
        // Reach an empty pending state before the controlled publication.
        for _ in 0..1000 {
            if matches!(app.step_with_ingress().unwrap(), DriverStep::Pending { .. }) {
                break;
            }
        }
        app.signal().gate.replace(Some(app.ingress()));
        for _ in 0..1000 {
            let step = app.step_with_ingress().unwrap();
            if app.bindings().seen == [83] {
                return;
            }
            assert!(
                !matches!(
                    step,
                    DriverStep::Pending {
                        registration: crate::execution::failure::WaitRegistration::Armed,
                        ..
                    }
                ),
                "accepted value parked without a future wake"
            );
        }
        panic!("accepted input did not execute");
    }

    #[test]
    fn pre_stop_staging_executes_after_delayed_capacity_release() {
        let hold = Rc::new(Cell::new(true));
        let mut app = instantiate::<Definition, _, _>(
            profile(),
            Clock { samples: 0 },
            DeterministicSignal::default(),
            |initialization| Worker::new(initialization.epoch(), hold.clone()),
        )
        .unwrap();
        let mut producer = app.ingress();
        submit_value(&mut producer, app.signal(), 37).unwrap();
        app.stop(StopRequest::Graceful {
            delay: Duration::from_nanos(100),
        })
        .unwrap();
        for _ in 0..1000 {
            assert!(!matches!(
                app.step_with_ingress().unwrap(),
                DriverStep::Terminal(_)
            ));
        }
        assert_eq!(producer.outstanding(), 1);
        hold.set(false);
        let terminal = (0..1000).find_map(|_| match app.step_with_ingress().unwrap() {
            DriverStep::Terminal(terminal) => Some(terminal),
            _ => None,
        });
        assert!(matches!(terminal, Some(Terminal::Graceful)));
        assert_eq!(producer.outstanding(), 0);
        assert_eq!(
            app.bindings().seen,
            [37],
            "graceful success lost pre-stop input"
        );
    }

    struct ShutdownDefinition;
    impl BindingRegistry for ShutdownDefinition {
        fn kind(&self, slot: BindingSlotIndex) -> Option<BindingKind> {
            NativeBindings.kind(slot)
        }
    }
    impl ApplicationDefinition for ShutdownDefinition {
        const REGISTRY: &'static Self = &Self;
        type Storage = InlineSchedulerStorage<8, 8>;
        type Gate = <Definition as ApplicationDefinition>::Gate;
        type Bindings = Worker;
        const ALLOW_EXECUTE_LATE: bool = false;
        fn schedule() -> LocalScheduleView<'static> {
            use boomerang_runtime_types::image::*;
            use tinymap::{SliceRange, TinyMapRef};
            let source = crate::test_support::images::shutdown_timer();
            static ACTIONS: [ActionImage; 2] = [
                ActionImage::new(
                    ScopeIndex::new(0),
                    ActionSlotIndex::new(0),
                    ActionTiming::Standard {
                        domain: TimingDomain::Physical,
                        min_delay_nanos: 0,
                    },
                    SliceRange::new(0, 1),
                    Some(BindingSlotIndex::new(2)),
                ),
                ActionImage::new(
                    ScopeIndex::new(0),
                    ActionSlotIndex::new(1),
                    ActionTiming::Shutdown,
                    SliceRange::new(1, 1),
                    None,
                ),
            ];
            static TRIGGERS: [LevelReactionImage; 2] = [
                LevelReactionImage::new(0, ReactionIndex::new(0)),
                LevelReactionImage::new(1, ReactionIndex::new(1)),
            ];
            let image = EnclaveImageView::new(EnclaveImage {
                actions: TinyMapRef::from_slice(&ACTIONS),
                reactions: source.enclave().reactions(),
                reaction_triggers: &TRIGGERS,
                storage_bounds: source.enclave().storage_bounds(),
                timer_startup_actions: &[],
                required_bindings: native().enclave().required_bindings(),
                shutdown_reactions: source.enclave().shutdown_reactions(),
                shutdown_actions: source.enclave().shutdown_actions(),
                ..crate::test_support::images::IMAGE.clone()
            })
            .unwrap();
            LocalScheduleView::new(image, *source.local()).unwrap()
        }
        fn storage() -> Result<Self::Storage, ExecutionError> {
            InlineSchedulerStorage::new(&Self::schedule())
        }
        fn admission(
            local: LocalScheduleView<'static>,
            epoch: ExecutionEpoch,
        ) -> Result<Self::Gate, ExecutionError> {
            Ok(TestGate::new(IngressBacking::new(local, epoch)?))
        }
    }

    #[test]
    fn delayed_pre_stop_input_precedes_exactly_one_shutdown_callback() {
        let hold = Rc::new(Cell::new(true));
        let mut app = instantiate::<ShutdownDefinition, _, _>(
            profile(),
            Clock { samples: 0 },
            DeterministicSignal::default(),
            |initialization| Worker::new(initialization.epoch(), hold.clone()),
        )
        .unwrap();
        let mut producer = app.ingress();
        submit_value(&mut producer, app.signal(), 37).unwrap();
        app.stop(StopRequest::Graceful {
            delay: Duration::from_nanos(100),
        })
        .unwrap();
        for _ in 0..1000 {
            app.step_with_ingress().unwrap();
        }
        assert_eq!(app.bindings().shutdown_calls, 0);
        hold.set(false);
        let terminal = (0..1000).find_map(|_| match app.step_with_ingress().unwrap() {
            DriverStep::Terminal(terminal) => Some(terminal),
            _ => None,
        });
        assert!(matches!(terminal, Some(Terminal::Graceful)));
        assert_eq!(app.bindings().seen, [37]);
        for _ in 0..10 {
            app.step_with_ingress().unwrap();
        }
        assert_eq!(app.bindings().shutdown_calls, 1);
    }

    #[test]
    fn continuous_input_preserves_bounded_work_and_event_backpressure() {
        let mut app = instantiate::<Definition<1, 16, 2>, _, _>(
            profile(),
            Clock { samples: 0 },
            DeterministicSignal::default(),
            |initialization| Worker::new(initialization.epoch(), Rc::new(Cell::new(false))),
        )
        .unwrap();
        let mut producer = app.ingress();
        let mut accepted = Vec::new();
        let mut full = 0;
        for value in 0..1000 {
            match submit_value(&mut producer, app.signal(), value) {
                Ok(()) => accepted.push(value),
                Err(rejected) => {
                    assert_eq!(
                        rejected.cause,
                        InputError::Admission(AdmissionError::Capacity)
                    );
                    assert_eq!(rejected.value, Value(value));
                    full += 1;
                }
            }
            app.step_with_ingress()
                .expect("bounded ingress failed at event capacity");
        }
        assert!(
            app.bindings().seen.len() >= 10,
            "ongoing producers starved ordinary work"
        );
        assert!(full > 0, "missing bounded producer backpressure");
        for _ in 0..1000 {
            app.step_with_ingress().unwrap();
        }
        assert_eq!(app.bindings().seen, accepted);
        assert_eq!(producer.outstanding(), 0);
    }
}

#[test]
fn paused_reservation_does_not_block_another_ready_publication() {
    let mut gate = TestGate::new(backing::<2>());
    let signal = DeterministicSignal::default();
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(0);
    let (resume_tx, resume_rx) = std::sync::mpsc::sync_channel(0);
    let mut producer = gate.clone();
    let producer_signal = DeterministicSignal::default();
    let worker = std::thread::spawn(move || {
        let held = ReservationGuard::reserve(&mut producer, &producer_signal, ActionIndex::new(0))
            .unwrap();
        ready_tx.send(()).unwrap();
        resume_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        drop(held);
    });
    ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    submit_value(&mut gate, &signal, 59).unwrap();
    let mut claim = Claim::take(&mut gate, &signal).unwrap().unwrap();
    assert_eq!(claim.value.take(), Some(Value(59)));
    assert_eq!(claim.gate.outstanding(), 2);
    claim.restore(Value(59)).unwrap();
    resume_tx.send(()).unwrap();
    worker.join().unwrap();
    assert_eq!(gate.outstanding(), 1);
}

#[test]
fn rejected_and_abandoned_values_drop_outside_the_gate() {
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    struct Probe {
        gate: TestGate<IngressBacking<'static, Probe, 2, 1>>,
        drops: Arc<AtomicUsize>,
    }
    impl Drop for Probe {
        fn drop(&mut self) {
            self.gate.outstanding();
            self.drops.fetch_add(1, Ordering::SeqCst);
        }
    }
    let mut gate =
        TestGate::new(IngressBacking::<Probe, 2, 1>::new(native(), ExecutionEpoch(1)).unwrap());
    let signal = DeterministicSignal::default();
    let drops = Arc::new(AtomicUsize::new(0));
    let value = Probe {
        gate: gate.clone(),
        drops: drops.clone(),
    };
    assert!(submit(
        &mut gate,
        &signal,
        ActionIndex::new(0),
        &mut Clock { samples: 0 },
        value
    )
    .is_ok());
    let claim = Claim::take(&mut gate, &signal).unwrap().unwrap();
    drop(claim);
    assert_eq!(signal.failure(), Some(ExecutionError::Invocation));
    assert_eq!(drops.load(Ordering::SeqCst), 1);
    assert_eq!(gate.outstanding(), 0);
    let value = Probe {
        gate: gate.clone(),
        drops: drops.clone(),
    };
    let rejected = submit(
        &mut gate,
        &signal,
        ActionIndex::new(0),
        &mut Clock { samples: 0 },
        value,
    )
    .err()
    .unwrap();
    assert_eq!(drops.load(Ordering::SeqCst), 1);
    drop(rejected);
    assert_eq!(drops.load(Ordering::SeqCst), 2);
}
