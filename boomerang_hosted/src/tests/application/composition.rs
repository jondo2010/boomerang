//! Native clock and gate adaptation through portable application resource interfaces.
//!
//! These tests check construction, retained storage, and concrete input payload ownership.
//! The adapter uses the shared application implementation rather than defining a hosted application type.

use crate::test_support::images::{self, profile};
use crate::{HostedSignal, SharedGate};
use boomerang_runtime::execution::application::*;
use boomerang_runtime::{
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
        admission::AdmissionExt, effects::EffectPolicy, lifecycle::DriverRelease, machine::Machine,
    },
    storage::{
        inline_table,
        scheduler::{InlineSchedulerStorage, SchedulerStorage},
        InlineTable, PayloadHandle, PayloadPool, PayloadSlot, Slot,
    },
    time::{ClockSample, ExecutionEpoch},
};
use boomerang_runtime::{
    execution::ingress::{IngressGate, ReservationGuard},
    time::Tag,
};
use boomerang_runtime_types::image::{
    ActionIndex, BindingKind, BindingSlotIndex, LocalScheduleView, ReactionIndex,
};
use core::time::Duration;
use std::vec::Vec;

#[derive(Debug)]
struct Value(u32);

struct Definition;
impl BindingRegistry for Definition {
    fn kind(&self, slot: BindingSlotIndex) -> Option<BindingKind> {
        images::NativeBindings.kind(slot)
    }
}
impl ApplicationDefinition for Definition {
    const REGISTRY: &'static Self = &Self;
    type Storage = InlineSchedulerStorage<8, 8>;
    type Gate = IngressBacking<'static, Value, 2, 1>;
    type Bindings = Recorder;
    const ALLOW_EXECUTE_LATE: bool = false;

    fn schedule() -> LocalScheduleView<'static> {
        images::native()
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

struct Recorder {
    pool: PayloadPool<Value, InlineTable<PayloadSlot, Slot<Value>, 2>>,
    seen: Vec<u32>,
    tags: Vec<Tag>,
    commands: [Option<Command>; 0],
}
impl Recorder {
    fn new(epoch: ExecutionEpoch) -> Result<Self, ExecutionError> {
        Ok(Self {
            pool: PayloadPool::new(epoch, inline_table(2, |_| Slot::default())?)?,
            seen: Vec::new(),
            tags: Vec::new(),
            commands: [],
        })
    }
}
impl Bindings<()> for Recorder {
    fn invoke<S: SchedulerStorage, E: EffectPolicy<Permits = ()>>(
        &mut self,
        _: ReactionIndex,
        access: boomerang_runtime::execution::driver::CallbackAccess<'_, ()>,
        machine: &Machine<'_, S, E>,
    ) -> CallbackOutcome {
        let payload = machine.action_value(ActionIndex::new(0)).unwrap();
        self.seen.push(self.pool.get(payload).unwrap().0);
        self.tags.push(access.tag());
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
    type Value = Value;
    fn insert_input(&mut self, value: Value) -> Result<PayloadHandle, (ExecutionError, Value)> {
        self.pool.insert(value)
    }
    fn take_input(&mut self, payload: PayloadHandle) -> Value {
        self.pool.take(payload).unwrap()
    }
}
impl IngressBinding<Value> for Recorder {
    fn insert_ingress(
        &mut self,
        _: ActionIndex,
        value: Value,
    ) -> Result<PayloadHandle, (ExecutionError, Value)> {
        self.pool.insert(value)
    }
}

struct Clock;
impl boomerang_runtime::execution::timing::Clock for Clock {
    fn sample(&mut self) -> Result<ClockSample, ExecutionError> {
        Ok(ClockSample {
            epoch: profile().epoch,
            elapsed: Duration::from_nanos(7),
        })
    }
}

#[test]
fn hosted_gate_composes_without_another_definition() {
    use boomerang_runtime::execution::ingress;

    let resources = DefinedResources::<Definition>::prepare(profile())
        .unwrap()
        .map_gate(|gate| Ok(SharedGate::new(gate)))
        .unwrap();
    let mut application = resources
        .initialize_with_bindings(Clock, DeterministicSignal::default(), |initialization| {
            Recorder::new(initialization.epoch())
        })
        .unwrap();
    let mut first = application.ingress();
    let mut second = application.ingress();
    ingress::submit(
        &mut first,
        application.signal(),
        ActionIndex::new(0),
        &mut Clock,
        Value(83),
    )
    .unwrap();
    assert_eq!(second.outstanding(), 1);
    for _ in 0..1000 {
        application.step_with_ingress().unwrap();
    }
    assert_eq!(application.bindings().seen, [83]);
    assert_eq!(second.outstanding(), 0);
}

#[test]
fn simultaneous_producers_publish_distinct_owned_values() {
    use std::sync::{Arc, Barrier};
    let mut app = DefinedResources::<Definition>::prepare(profile())
        .unwrap()
        .map_gate(|gate| Ok(SharedGate::new(gate)))
        .unwrap()
        .initialize_with_bindings(Clock, HostedSignal::default(), |initialization| {
            Recorder::new(initialization.epoch())
        })
        .unwrap();
    let mut gate = app.ingress();
    let signal = app.signal().clone();
    let barrier = Arc::new(Barrier::new(3));
    let mut workers = std::vec::Vec::new();
    for value in [11, 29] {
        let mut producer = gate.clone();
        let signal = signal.clone();
        let barrier = barrier.clone();
        workers.push(std::thread::spawn(move || {
            let reserved =
                ReservationGuard::reserve(&mut producer, &signal, ActionIndex::new(0)).unwrap();
            barrier.wait();
            reserved
                .publish(
                    ClockSample {
                        epoch: ExecutionEpoch(1),
                        elapsed: Duration::from_nanos(7),
                    },
                    Value(value),
                )
                .unwrap();
        }));
    }
    barrier.wait();
    for worker in workers {
        worker.join().unwrap();
    }
    assert_eq!(gate.outstanding(), 2);
    let mut values = gate.with_ingress(|_, values| {
        values
            .values()
            .flatten()
            .map(|value| value.0)
            .collect::<Vec<_>>()
    });
    for _ in 0..1000 {
        app.step_with_ingress().unwrap();
    }
    let mut tags = app.bindings().tags.clone();
    values.sort();
    tags.sort();
    assert_eq!(values, [11, 29]);
    assert_eq!(
        tags,
        [
            Tag::new(Duration::from_nanos(7), 0),
            Tag::new(Duration::from_nanos(7), 1)
        ]
    );
}
