use super::*;
use crate::{
    error::ExecutionError,
    execution::{
        driver::Bindings,
        failure::DeterministicSignal,
        ingress::{IngressBacking, IngressBinding},
        input::InputBinding,
        invocation::{CallbackOutcome, Command},
        setup::BindingRegistry,
    },
    sched::{
        admission::{AdmissionExt, AdmissionGate, AdmissionState},
        effects::EffectPolicy,
        lifecycle::DriverRelease,
        machine::Machine,
    },
    storage::{
        inline_table,
        scheduler::{InlineSchedulerStorage, SchedulerStorage},
        InlineTable, PayloadHandle, PayloadPool, PayloadSlot, Slot,
    },
    test_support::images::{self, profile},
    time::{ClockSample, ExecutionEpoch},
};
use boomerang_runtime_types::image::{
    ActionIndex, BindingKind, BindingSlotIndex, LocalScheduleView, ReactionIndex,
};
use core::{cell::Cell, time::Duration};
use std::vec::Vec;

std::thread_local! {
    static STORAGE_CALLS: Cell<usize> = const { Cell::new(0) };
}

struct Definition;
impl BindingRegistry for Definition {
    fn kind(&self, slot: BindingSlotIndex) -> Option<BindingKind> {
        images::NativeBindings.kind(slot)
    }
}
impl ApplicationDefinition for Definition {
    const REGISTRY: &'static Self = &Self;
    type Storage = InlineSchedulerStorage<8, 8>;
    type Gate = IngressBacking<'static, u32, 2, 1>;
    type Bindings = Recorder;
    const ALLOW_EXECUTE_LATE: bool = false;

    fn schedule() -> LocalScheduleView<'static> {
        images::native()
    }
    fn storage() -> Result<Self::Storage, ExecutionError> {
        STORAGE_CALLS.with(|calls| calls.set(calls.get() + 1));
        InlineSchedulerStorage::new(&Self::schedule())
    }
    fn admission(
        local: LocalScheduleView<'static>,
        epoch: ExecutionEpoch,
    ) -> Result<Self::Gate, ExecutionError> {
        IngressBacking::new(local, epoch)
    }
}

struct Recorder {
    pool: PayloadPool<u32, InlineTable<PayloadSlot, Slot<u32>, 2>>,
    seen: Vec<u32>,
    commands: [Option<Command>; 0],
}
impl Recorder {
    fn new(epoch: ExecutionEpoch) -> Result<Self, ExecutionError> {
        Ok(Self {
            pool: PayloadPool::new(epoch, inline_table(2, |_| Slot::default())?)?,
            seen: Vec::new(),
            commands: [],
        })
    }
}
impl Bindings<()> for Recorder {
    fn invoke<S: SchedulerStorage, E: EffectPolicy<Permits = ()>>(
        &mut self,
        _: ReactionIndex,
        _: crate::execution::driver::CallbackAccess<'_, ()>,
        machine: &Machine<'_, S, E>,
    ) -> CallbackOutcome {
        let payload = machine.action_value(ActionIndex::new(0)).unwrap();
        self.seen.push(*self.pool.get(payload).unwrap());
        CallbackOutcome::unit()
    }
    fn commands(&mut self) -> &mut [Option<Command>] {
        &mut self.commands
    }
    fn release(&mut self, payload: PayloadHandle) {
        self.pool.take(payload).unwrap();
    }
    fn release_driver(&mut self) -> DriverRelease {
        DriverRelease::Complete
    }
}
impl InputBinding<0> for Recorder {
    type Value = u32;
    fn insert_input(&mut self, value: u32) -> Result<PayloadHandle, (ExecutionError, u32)> {
        self.pool.insert(value)
    }
    fn take_input(&mut self, payload: PayloadHandle) -> u32 {
        self.pool.take(payload).unwrap()
    }
}
impl IngressBinding<u32> for Recorder {
    fn insert_ingress(
        &mut self,
        _: ActionIndex,
        value: u32,
    ) -> Result<PayloadHandle, (ExecutionError, u32)> {
        self.pool.insert(value)
    }
}

// This wrapper provides admission alone. Ordinary construction and stepping require no ingress trait.
struct WrappedGate<G>(G);
impl<G: AdmissionGate> AdmissionGate for WrappedGate<G> {
    fn with<R>(&mut self, operation: impl FnOnce(&mut AdmissionState<'_>) -> R) -> R {
        self.0.with(operation)
    }
    fn with_acceptance<R>(&mut self, operation: impl FnOnce(&mut AdmissionState<'_>) -> R) -> R {
        self.0.with_acceptance(operation)
    }
}

struct Clock;
impl crate::execution::timing::Clock for Clock {
    fn sample(&mut self) -> Result<ClockSample, ExecutionError> {
        Ok(ClockSample {
            epoch: profile().epoch,
            elapsed: Duration::from_nanos(7),
        })
    }
}

#[cfg(feature = "diagnostics")]
#[test]
fn native_delivery_preserves_identity_and_suppresses_repeated_waits() {
    use crate::diagnostics::{Diagnostics, Event};
    std::thread_local! { static EVENTS: Cell<Vec<Event>> = const { Cell::new(Vec::new()) }; }
    let sink = Diagnostics::new(7, |run, enclave, epoch, event| {
        assert_eq!(run, 7);
        assert_eq!(epoch, profile().epoch);
        assert_eq!(
            enclave,
            Definition::schedule().enclave().enclave_id().as_str()
        );
        EVENTS.with(|events| {
            let mut log = events.take();
            log.push(event);
            events.set(log);
        });
    });
    let mut app = DefinedResources::<Definition>::prepare(profile())
        .unwrap()
        .with_diagnostics(sink)
        .initialize(Clock, DeterministicSignal::default(), |context| {
            Recorder::new(context.epoch())
        })
        .unwrap();
    let first = app
        .with_ingress(|gate, _| gate.reserve(ActionIndex::new(0)))
        .unwrap();
    let second = app
        .with_ingress(|gate, _| gate.reserve(ActionIndex::new(0)))
        .unwrap();
    assert_eq!(app.submit::<0>(51).unwrap_err().value, 51);
    app.with_ingress(|gate, _| {
        gate.cancel(first).unwrap();
        gate.cancel(second).unwrap();
    });
    app.submit::<0>(73).unwrap();
    for _ in 0..1000 {
        app.step().unwrap();
    }
    let log = EVENTS.with(Cell::take);
    assert!(log.iter().any(
        |event| matches!(event,Event::Rejected{action,reason:"capacity"} if action.as_u32()==0)
    ));
    let admissions: Vec<_> = log
        .iter()
        .filter_map(|e| match e {
            Event::Admission {
                origin: "physical",
                sequence: Some(id),
                tag,
                ..
            } => Some((*id, *tag)),
            _ => None,
        })
        .collect();
    assert_eq!(admissions.len(), 1);
    assert!(log
        .iter()
        .any(|e| matches!(e,Event::Delivery{sequence,tag,..} if (*sequence,*tag)==admissions[0])));
    assert_eq!(
        log.iter().filter(|e| matches!(e, Event::Wait(..))).count(),
        1
    );
    assert_eq!(app.bindings().seen, [73]);
}

#[test]
fn wrapped_resources_preserve_storage_and_reserved_admission() {
    let calls = STORAGE_CALLS.with(Cell::get);
    let mut resources = DefinedResources::<Definition>::prepare(profile()).unwrap();
    let reservation = resources.gate_mut().reserve(ActionIndex::new(0)).unwrap();
    let mut resources = resources.map_gate(|gate| Ok(WrappedGate(gate))).unwrap();
    assert_eq!(resources.gate_mut().outstanding(), 1);
    resources.gate_mut().cancel(reservation).unwrap();

    let mut application = resources
        .initialize(Clock, DeterministicSignal::default(), |initialization| {
            Recorder::new(initialization.epoch())
        })
        .unwrap();
    application.submit::<0>(73).unwrap();
    for _ in 0..1000 {
        Application::step(&mut application).unwrap();
    }
    assert_eq!(application.bindings().seen, [73]);
    assert_eq!(STORAGE_CALLS.with(Cell::get), calls + 1);
}

#[test]
fn gate_mapping_rejects_foreign_identity_before_the_factory() {
    for (image, epoch) in [
        (images::native(), ExecutionEpoch(2)),
        (images::local(), profile().epoch),
    ] {
        let factory_calls = Cell::new(0);
        let mapped = DefinedResources::<Definition>::prepare(profile())
            .unwrap()
            .map_gate(|_| IngressBacking::<u32, 2, 1>::new(image, epoch));
        assert!(matches!(&mapped, Err(ExecutionError::StaleIdentity)));
        let result = mapped.and_then(|resources| {
            resources.initialize_with_bindings(
                Clock,
                DeterministicSignal::default(),
                |initialization| {
                    factory_calls.set(factory_calls.get() + 1);
                    Recorder::new(initialization.epoch())
                },
            )
        });
        assert!(matches!(result, Err(ExecutionError::StaleIdentity)));
        assert_eq!(factory_calls.get(), 0);
    }
}

#[test]
fn initialization_rechecks_identity_after_platform_setup() {
    let factory_calls = Cell::new(0);
    let mut resources = DefinedResources::<Definition>::prepare(profile()).unwrap();
    *resources.gate_mut() = IngressBacking::new(images::native(), ExecutionEpoch(2)).unwrap();
    let result = resources.initialize(Clock, DeterministicSignal::default(), |initialization| {
        factory_calls.set(factory_calls.get() + 1);
        Recorder::new(initialization.epoch())
    });
    assert!(matches!(result, Err(ExecutionError::StaleIdentity)));
    assert_eq!(factory_calls.get(), 0);
}

#[test]
fn stop_snapshot_refreshes_the_driver_clock_before_the_next_callback() {
    struct TimerDefinition;
    impl BindingRegistry for TimerDefinition {
        fn kind(&self, slot: BindingSlotIndex) -> Option<BindingKind> {
            images::Bindings.kind(slot)
        }
    }
    impl ApplicationDefinition for TimerDefinition {
        const REGISTRY: &'static Self = &Self;
        type Storage = InlineSchedulerStorage<8, 8>;
        type Gate = IngressBacking<'static, u32, 2, 1>;
        type Bindings = Counter;
        const ALLOW_EXECUTE_LATE: bool = false;
        fn schedule() -> LocalScheduleView<'static> {
            images::local()
        }
        fn storage() -> Result<Self::Storage, ExecutionError> {
            InlineSchedulerStorage::new(&Self::schedule())
        }
        fn admission(
            local: LocalScheduleView<'static>,
            epoch: ExecutionEpoch,
        ) -> Result<Self::Gate, ExecutionError> {
            IngressBacking::new(local, epoch)
        }
    }
    struct Counter(usize);
    impl Bindings<()> for Counter {
        fn invoke<S: SchedulerStorage, E: EffectPolicy<Permits = ()>>(
            &mut self,
            _: ReactionIndex,
            _: crate::execution::driver::CallbackAccess<'_, ()>,
            _: &Machine<'_, S, E>,
        ) -> CallbackOutcome {
            self.0 += 1;
            CallbackOutcome::unit()
        }
        fn commands(&mut self) -> &mut [Option<Command>] {
            &mut []
        }
        fn release(&mut self, _: PayloadHandle) {
            panic!("timer has no payloads");
        }
        fn release_driver(&mut self) -> DriverRelease {
            DriverRelease::Complete
        }
    }

    struct CountingClock(u64);
    impl crate::execution::timing::Clock for CountingClock {
        fn sample(&mut self) -> Result<crate::time::ClockSample, ExecutionError> {
            self.0 += 1;
            Ok(crate::time::ClockSample {
                epoch: images::profile().epoch,
                elapsed: Duration::from_nanos(self.0),
            })
        }
    }
    let mut profile = images::profile();
    profile.physical_mapping = true;
    let mut app = instantiate::<TimerDefinition, _, _>(
        profile,
        CountingClock(0),
        crate::execution::failure::DeterministicSignal::default(),
        |_| Ok(Counter(0)),
    )
    .unwrap();
    app.delegate_lifecycle();
    app.step().unwrap();
    let stop = app
        .safe_stop_tag()
        .unwrap()
        .checked_delay(Duration::from_secs(1))
        .unwrap();
    app.install_stop_tag(stop, false).unwrap();
    for _ in 0..100 {
        app.step().unwrap();
        if app.bindings().0 == 1 {
            return;
        }
    }
    panic!("stop snapshot prevented the permitted callback");
}

#[test]
fn passive_output_reads_only_proven_intervals_in_the_current_execution() {
    use crate::sched::progress::Completion;
    use crate::time::{ProgressBound, Tag};
    use boomerang_runtime_types::image::ReactorIndex;
    let mut app =
        DefinedResources::<Definition>::prepare(crate::execution::setup::ExecutionProfile {
            physical_mapping: true,
            ..profile()
        })
        .unwrap()
        .initialize(Clock, DeterministicSignal::default(), |context| {
            Recorder::new(context.epoch())
        })
        .unwrap();
    let owner = ReactorIndex::new(0);
    let closed = ProgressBound::ThroughTime(Duration::from_nanos(6));
    let current = ProgressBound::ThroughTag(Tag::new(Duration::from_nanos(7), 0));
    assert_eq!(app.output_completion(owner, closed), Completion::Pending);
    for _ in 0..1000 {
        if matches!(
            app.step().unwrap(),
            crate::execution::driver::DriverStep::Pending { .. }
        ) {
            break;
        }
    }
    assert_eq!(app.output_completion(owner, closed), Completion::Complete);
    assert_eq!(app.output_completion(owner, current), Completion::Pending);
    assert_eq!(app.executed_invocations(), 0);
    use crate::execution::failure::FailureSignal;
    app.signal().latch(ExecutionError::Platform);
    assert_eq!(
        app.output_completion(owner, closed),
        Completion::Failed(ExecutionError::Platform)
    );
}
