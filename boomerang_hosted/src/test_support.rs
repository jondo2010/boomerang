//! Authored definitions and a caller-thread harness for native deployment scenarios.
//!
//! Crate-level application suites and private coordinator tests share these fixtures.
//! `Body` retains non-Send state inside its worker and exposes barriers around report access and cleanup.
//! `Running` owns the test caller thread while the test controls producers and authored callbacks.

use crate::{
    DeploymentRunner, ExecutionHandle, ExecutionObserver, ExecutionOptions, JoinedReport,
    NativeClock,
};
pub(crate) use boomerang_hosted_test_images as images;
use boomerang_runtime::{
    error::ExecutionError,
    execution::{
        application::ApplicationDefinition,
        driver::Bindings,
        ingress::{IngressBacking, IngressBinding},
        invocation::{CallbackOutcome, Command},
        setup::BindingRegistry,
    },
    sched::{
        effects::EffectPolicy,
        lifecycle::{DriverRelease, IdlePolicy, StopRequest},
        machine::Machine,
    },
    storage::{
        scheduler::{InlineSchedulerStorage, SchedulerStorage},
        InlineTable, PayloadHandle, PayloadPool, PayloadSlot, Slot,
    },
    time::ExecutionEpoch,
};
use boomerang_runtime_types::image::*;
use std::{
    cell::Cell,
    rc::Rc,
    sync::{mpsc, Arc, Barrier, Mutex},
};

pub(crate) struct Definition<const ID: usize, const BAD: bool = false, const EFFECT: bool = false>;
impl<const ID: usize, const BAD: bool, const EFFECT: bool> BindingRegistry
    for Definition<ID, BAD, EFFECT>
{
    fn kind(&self, slot: BindingSlotIndex) -> Option<BindingKind> {
        images::Bindings.kind(slot)
    }
}
impl<const ID: usize, const BAD: bool, const EFFECT: bool> ApplicationDefinition
    for Definition<ID, BAD, EFFECT>
{
    const REGISTRY: &'static Self = &Self;
    type Storage = InlineSchedulerStorage<8, 8>;
    type Gate = IngressBacking<'static, u32, 2, 1>;
    type Bindings = Body;
    const ALLOW_EXECUTE_LATE: bool = false;
    fn schedule() -> LocalScheduleView<'static> {
        let mut image = images::IMAGE.clone();
        if EFFECT {
            static ROWS: std::sync::LazyLock<[ReactionImage; 1]> = std::sync::LazyLock::new(|| {
                [images::REACTIONS[0].clone().with_external_effect(true)]
            });
            image.reactions = tinymap::TinyMapRef::from_slice(&*ROWS);
        }
        image.enclave_id = EnclaveId::new(if ID == 0 { "first" } else { "second" });
        LocalScheduleView::new(EnclaveImageView::new(image).unwrap(), images::LOCAL).unwrap()
    }
    fn storage() -> Result<Self::Storage, ExecutionError> {
        if BAD {
            return Err(ExecutionError::Capacity {
                resource: "test storage",
            });
        }
        InlineSchedulerStorage::new(&Self::schedule())
    }
    fn admission(
        local: LocalScheduleView<'static>,
        epoch: ExecutionEpoch,
    ) -> Result<Self::Gate, ExecutionError> {
        IngressBacking::new(local, epoch)
    }
}
pub(crate) type DriverDefinition = Definition<0, false, true>;
pub(crate) fn driver_profile() -> boomerang_runtime::execution::setup::ExecutionProfile {
    boomerang_runtime::execution::setup::ExecutionProfile {
        physical_mapping: true,
        ..images::profile()
    }
}
pub(crate) struct Body {
    pub(crate) local: Rc<Cell<usize>>,
    pub(crate) callback: Box<dyn FnMut() -> CallbackOutcome>,
    pub(crate) cleanup: Option<Box<dyn FnOnce()>>,
    pub(crate) commands: [Option<Command>; 1],
    pub(crate) report_hold: Option<(mpsc::Sender<()>, Arc<Barrier>)>,
    pub(crate) report_panic: bool,
}
impl Body {
    pub(crate) fn new(callback: impl FnMut() -> CallbackOutcome + 'static) -> Self {
        Self {
            local: Rc::new(Cell::new(0)),
            callback: Box::new(callback),
            cleanup: None,
            commands: [None],
            report_hold: None,
            report_panic: false,
        }
    }
}
impl Drop for Body {
    fn drop(&mut self) {
        if let Some(cleanup) = self.cleanup.take() {
            cleanup();
        }
    }
}
impl IngressBinding<u32> for Body {
    fn insert_ingress(
        &mut self,
        _: ActionIndex,
        value: u32,
    ) -> Result<PayloadHandle, (ExecutionError, u32)> {
        Err((
            ExecutionError::Capacity {
                resource: "unused fixture payload",
            },
            value,
        ))
    }
}
impl Bindings<()> for Body {
    fn invoke<S: SchedulerStorage, E: EffectPolicy<Permits = ()>>(
        &mut self,
        _: ReactionIndex,
        _: boomerang_runtime::execution::driver::CallbackAccess<'_, ()>,
        _: &Machine<'_, S, E>,
    ) -> CallbackOutcome {
        self.local.set(self.local.get() + 1);
        (self.callback)()
    }
    fn commands(&mut self) -> &mut [Option<Command>] {
        if let Some((entered, hold)) = self.report_hold.take() {
            entered.send(()).unwrap();
            hold.wait();
        }
        assert!(!self.report_panic, "report access failed");
        &mut self.commands
    }
    fn release(&mut self, _: PayloadHandle) {
        panic!("fixture has no payloads");
    }
    fn release_driver(&mut self) -> DriverRelease {
        DriverRelease::Complete
    }
}
pub(crate) fn options() -> ExecutionOptions {
    ExecutionOptions {
        idle: IdlePolicy::StopWhenIdle,
        ..Default::default()
    }
}
pub(crate) fn clock() -> NativeClock {
    NativeClock::new().bind(images::profile().epoch)
}

/// Runs the blocking public entrypoint on a harness-owned caller thread.
pub(crate) struct Running {
    handle: ExecutionHandle,
    caller: Option<std::thread::JoinHandle<JoinedReport>>,
    report: Option<JoinedReport>,
}
pub(crate) fn launch(runner: DeploymentRunner) -> Running {
    let handle = runner.handle();
    let caller = std::thread::spawn(move || runner.run());
    Running {
        handle,
        caller: Some(caller),
        report: None,
    }
}
impl Running {
    pub(crate) fn observer(&self) -> ExecutionObserver {
        self.handle.observer()
    }
    pub(crate) fn stop(&self, request: StopRequest) -> Result<(), ExecutionError> {
        self.handle.stop(request)
    }
    pub(crate) fn is_finished(&self) -> bool {
        self.caller
            .as_ref()
            .is_none_or(|caller| caller.is_finished())
    }
    pub(crate) fn join(&mut self) -> &JoinedReport {
        if let Some(caller) = self.caller.take() {
            self.report = Some(caller.join().expect("run caller"));
        }
        self.report.as_ref().expect("joined report")
    }
}
impl Drop for Running {
    fn drop(&mut self) {
        if self.caller.is_some() {
            let _ = self.handle.stop(StopRequest::Abort);
            self.join();
        }
    }
}

type Pool = PayloadPool<u32, InlineTable<PayloadSlot, Slot<u32>, 2>>;
pub(crate) struct InputDefinition;
impl BindingRegistry for InputDefinition {
    fn kind(&self, slot: BindingSlotIndex) -> Option<BindingKind> {
        images::NativeBindings.kind(slot)
    }
}
impl ApplicationDefinition for InputDefinition {
    const REGISTRY: &'static Self = &Self;
    type Storage = InlineSchedulerStorage<8, 8>;
    type Gate = IngressBacking<'static, u32, 2, 1>;
    type Bindings = InputBody;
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
pub(crate) struct InputBody {
    pub(crate) pool: Pool,
    pub(crate) seen: Arc<Mutex<Vec<u32>>>,
}
impl IngressBinding<u32> for InputBody {
    fn insert_ingress(
        &mut self,
        _: ActionIndex,
        value: u32,
    ) -> Result<PayloadHandle, (ExecutionError, u32)> {
        self.pool.insert(value)
    }
}
impl Bindings<()> for InputBody {
    fn invoke<S: SchedulerStorage, E: EffectPolicy<Permits = ()>>(
        &mut self,
        _: ReactionIndex,
        _: boomerang_runtime::execution::driver::CallbackAccess<'_, ()>,
        machine: &Machine<'_, S, E>,
    ) -> CallbackOutcome {
        self.seen.lock().unwrap().push(
            *self
                .pool
                .get(machine.action_value(ActionIndex::new(0)).unwrap())
                .unwrap(),
        );
        CallbackOutcome::unit()
    }
    fn commands(&mut self) -> &mut [Option<Command>] {
        &mut []
    }
    fn release(&mut self, payload: PayloadHandle) {
        self.pool.take(payload).unwrap();
    }
    fn release_driver(&mut self) -> DriverRelease {
        DriverRelease::Complete
    }
}
