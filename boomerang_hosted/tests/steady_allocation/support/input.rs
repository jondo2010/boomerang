//! Allocation evidence across active native inbox publication and complete worker delivery.
//!
//! One unmeasured delivery precedes measurement.
//! The fixture then holds each completed release until the next value is queued.
//! This excludes native sleeper registration while retaining production reservation, transport, validation, callback, and release operations.

use super::Meter;
use boomerang_hosted::{DeploymentRunner, ExecutionOptions, NativeClock};
use boomerang_runtime::{
    error::ExecutionError,
    execution::{
        application::ApplicationDefinition,
        driver::Bindings,
        ingress::{IngressBacking, IngressBinding},
        input::InputEndpoint,
        invocation::{CallbackOutcome, Command},
        setup::BindingRegistry,
    },
    sched::{
        effects::EffectPolicy,
        lifecycle::{DriverRelease, StopRequest},
        machine::Machine,
    },
    storage::{
        inline_table,
        scheduler::{InlineSchedulerStorage, SchedulerStorage},
        InlineTable, PayloadHandle, PayloadPool, PayloadSlot, Slot,
    },
    time::ExecutionEpoch,
};
use boomerang_runtime_types::image::*;
use std::{
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use boomerang_hosted_test_images as images;

/// Concrete payload without a `Clone` implementation.
#[derive(Debug)]
struct Value(u32);

/// Physical-action definition over the shared compiled topology fixture.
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
    type Bindings = Body;
    const ALLOW_EXECUTE_LATE: bool = false;
    fn schedule() -> LocalScheduleView<'static> {
        images::native()
    }
    fn storage() -> Result<Self::Storage, ExecutionError> {
        InlineSchedulerStorage::new(&Self::schedule())
    }
    fn admission(
        image: LocalScheduleView<'static>,
        epoch: ExecutionEpoch,
    ) -> Result<Self::Gate, ExecutionError> {
        IngressBacking::new(image, epoch)
    }
}

/// Worker-owned payload pool and preallocated observations of callback and release completion.
struct Body {
    pool: PayloadPool<Value, InlineTable<PayloadSlot, Slot<Value>, 2>>,
    observed: Arc<AtomicU32>,
    released: Arc<AtomicU32>,
    resume: Arc<AtomicU32>,
}

/// Releases a paused fixture callback before execution cleanup if an assertion unwinds.
struct ResumeOnDrop(Arc<AtomicU32>);
impl Drop for ResumeOnDrop {
    fn drop(&mut self) {
        self.0.store(u32::MAX, Ordering::Release);
    }
}
impl IngressBinding<Value> for Body {
    fn insert_ingress(
        &mut self,
        _: ActionIndex,
        value: Value,
    ) -> Result<PayloadHandle, (ExecutionError, Value)> {
        self.pool.insert(value)
    }
}
impl Bindings<()> for Body {
    fn invoke<S: SchedulerStorage, E: EffectPolicy<Permits = ()>>(
        &mut self,
        _: ReactionIndex,
        _: boomerang_runtime::execution::driver::CallbackAccess<'_, ()>,
        machine: &Machine<'_, S, E>,
    ) -> CallbackOutcome {
        let value = self
            .pool
            .get(machine.action_value(ActionIndex::new(0)).unwrap())
            .unwrap();
        self.observed.store(value.0, Ordering::Release);
        CallbackOutcome::unit()
    }
    fn commands(&mut self) -> &mut [Option<Command>] {
        &mut []
    }
    fn release(&mut self, payload: PayloadHandle) {
        let value = self.pool.take(payload).unwrap();
        self.released.store(value.0, Ordering::Release);
        while self.resume.load(Ordering::Acquire) <= value.0 {
            std::thread::yield_now();
        }
    }
    fn release_driver(&mut self) -> DriverRelease {
        DriverRelease::Complete
    }
}

/// Measures 100 active native deliveries after one unmeasured setup delivery.
pub fn deliver(meter: &mut impl Meter) {
    let profile = images::profile();
    let clock = NativeClock::new().bind(profile.epoch);
    let observed = Arc::new(AtomicU32::new(0));
    let released = Arc::new(AtomicU32::new(0));
    let resume = Arc::new(AtomicU32::new(1));
    let callback_observation = observed.clone();
    let release_observation = released.clone();
    let worker_resume = resume.clone();
    let mut runner = DeploymentRunner::new(ExecutionOptions::default());
    let mut inputs = runner
        .add_with_resources::<Definition, _>(
            profile,
            clock.clone(),
            |epoch| PayloadPool::new(epoch, inline_table(2, |_| Slot::default())?),
            move |_, pool| {
                Ok(Body {
                    pool,
                    observed: callback_observation,
                    released: release_observation,
                    resume: worker_resume,
                })
            },
        )
        .unwrap();
    let execution = runner.handle();
    let caller = std::thread::spawn(move || runner.run());
    while !inputs.is_ready() {
        assert_eq!(
            execution.status(),
            boomerang_hosted::TerminalStatus::Pending
        );
        std::thread::yield_now();
    }
    let _resume_on_drop = ResumeOnDrop(resume.clone());
    inputs.submit(ActionIndex::new(0), Value(1)).unwrap();
    let limit = Instant::now() + Duration::from_secs(5);
    while released.load(Ordering::Acquire) != 1 {
        assert!(Instant::now() < limit, "worker did not release setup input");
        std::thread::yield_now();
    }
    for value in 2..=101 {
        let limit = Instant::now() + Duration::from_secs(5);
        meter.measure(|| {
            inputs.submit(ActionIndex::new(0), Value(value)).unwrap();
            resume.store(value, Ordering::Release);
            while released.load(Ordering::Acquire) != value {
                assert!(Instant::now() < limit, "worker did not release input");
                std::thread::yield_now();
            }
            assert_eq!(observed.load(Ordering::Acquire), value);
        });
    }
    resume.store(102, Ordering::Release);
    execution.stop(StopRequest::Abort).unwrap();
    assert!(caller.join().unwrap().failure.is_none());
}
