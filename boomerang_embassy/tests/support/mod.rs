//! A bounded timer application that uses the public production driver.

use std::cell::Cell;

use boomerang_embassy::{EmbassyClock, EmbassySignal};
use boomerang_runtime::{
    error::ExecutionError,
    execution::{
        application::Application,
        driver::{Bindings, Driver, DriverStep, ExecutionPolicy},
        failure::{FailureSignal, WaitRegistration, WakeToken},
        invocation::{CallbackOutcome, Command},
        setup::{BindingRegistry, ExecutionProfile, Pacing, Prepared},
        timing::Clock,
    },
    sched::{
        admission::DeterministicGate,
        effects::{EffectPolicy, NoDeferred},
        lifecycle::{DriverRelease, IdlePolicy, StopRequest},
        machine::Machine,
    },
    storage::{
        scheduler::{InlineSchedulerStorage, SchedulerStorage},
        PayloadHandle,
    },
    time::ClockSample,
};
use boomerang_runtime_types::image::*;
use tinymap::{IndexSpan, SliceRange, TinyMapRef};

static REACTORS: [ReactorImage; 1] = [ReactorImage::new(
    BindingSlotIndex::new(0),
    StateSlotIndex::new(0),
    ScopeIndex::new(0),
    IndexSpan::new(0, 0),
    None,
    None,
)];
static ACTIONS: [ActionImage; 1] = [ActionImage::new(
    ScopeIndex::new(0),
    ActionSlotIndex::new(0),
    ActionTiming::Timer { period_nanos: None },
    SliceRange::new(0, 1),
    None,
)];
static REACTIONS: [ReactionImage; 1] = [ReactionImage::new(
    ReactorIndex::new(0),
    ScopeIndex::new(0),
    0,
    BindingSlotIndex::new(1),
    SliceRange::new(0, 0),
    SliceRange::new(0, 0),
    SliceRange::new(0, 0),
    SliceRange::new(0, 0),
)];
static SCOPES: [ScopeImage; 1] = [ScopeImage::new(
    None,
    ReactorIndex::new(0),
    None,
    SliceRange::new(0, 1),
    SliceRange::new(0, 0),
    SliceRange::new(0, 0),
    SliceRange::new(0, 0),
    SliceRange::new(0, 0),
    SliceRange::new(0, 0),
)];
static TRIGGERS: [LevelReactionImage; 1] = [LevelReactionImage::new(0, ReactionIndex::new(0))];
static DESCENDANTS: [ScopeIndex; 1] = [ScopeIndex::new(0)];
static STARTUPS: [TimerStartupImage; 1] = [TimerStartupImage::new(ActionIndex::new(0), 50_000_000)];
static REQUIRED: [RequiredBindingImage; 2] = [
    RequiredBindingImage::new(BindingSlotId::new("astate"), BindingKind::StateInitializer),
    RequiredBindingImage::new(BindingSlotId::new("breaction"), BindingKind::Reaction),
];
static IMAGE: EnclaveImage<'static> = EnclaveImage {
    enclave_id: EnclaveId::new("embassy-test"),
    reactors: TinyMapRef::from_slice(&REACTORS),
    actions: TinyMapRef::from_slice(&ACTIONS),
    ports: TinyMapRef::from_slice(&[]),
    reactions: TinyMapRef::from_slice(&REACTIONS),
    modes: TinyMapRef::from_slice(&[]),
    scopes: TinyMapRef::from_slice(&SCOPES),
    reaction_triggers: &TRIGGERS,
    reaction_use_ports: &[],
    reaction_effect_ports: &[],
    reaction_actions: &[],
    reaction_modes: &[],
    scope_descendants: &DESCENDANTS,
    scope_logical_actions: &[],
    scope_timer_startups: &[],
    scope_reset_reactions: &[],
    scope_startup_reactions: &[],
    scope_shutdown_reactions: &[],
    startup_actions: &[],
    timer_startup_actions: &STARTUPS,
    shutdown_reactions: &[],
    shutdown_actions: &[],
    routes: TinyMapRef::from_slice(&[]),
    required_bindings: TinyMapRef::from_slice(&REQUIRED),
    storage_bounds: &StorageBounds::new(1, 1, 1, 0, 0, 0),
};
const LOCAL: LocalScheduleImage<'static> = LocalScheduleImage {
    reactions: TinyMapRef::from_slice(&[ReactionPolicyImage {
        priority: 0,
        deadline: None,
        deferred_operations: 0,
    }]),
    action_dependants: TinyMapRef::from_slice(&[SliceRange::new(0, 1)]),
    reaction_dependants: TinyMapRef::from_slice(&[SliceRange::new(0, 1)]),
    dependants: &[ReactorIndex::new(0)],
    capacities: LocalCapacityImage {
        events: 8,
        admissions: 2,
        active_invocations: 1,
        commands_per_invocation: 4,
        deferred_operations: 0,
        acknowledgments: 0,
        work_per_turn: 1,
    },
};

pub struct Callbacks<'a>(&'a Cell<usize>);
impl BindingRegistry for Callbacks<'_> {
    fn kind(&self, slot: BindingSlotIndex) -> Option<BindingKind> {
        REQUIRED
            .get(slot.as_u32() as usize)
            .map(|required| required.kind())
    }
}
impl Bindings<()> for Callbacks<'_> {
    fn invoke<S: SchedulerStorage, E: EffectPolicy<Permits = ()>>(
        &mut self,
        _: ReactionIndex,
        _: boomerang_runtime::execution::driver::CallbackAccess<'_, ()>,
        _: &Machine<'_, S, E>,
    ) -> CallbackOutcome {
        self.0.set(self.0.get() + 1);
        CallbackOutcome::unit()
    }
    fn commands(&mut self) -> &mut [Option<Command>] {
        &mut []
    }
    fn release(&mut self, _: PayloadHandle) {
        unreachable!()
    }
    fn release_driver(&mut self) -> DriverRelease {
        DriverRelease::Complete
    }
}

pub struct RecordingSignal<'a> {
    inner: &'a EmbassySignal,
    publications: &'a Cell<usize>,
}
impl AsRef<EmbassySignal> for RecordingSignal<'_> {
    fn as_ref(&self) -> &EmbassySignal {
        self.inner
    }
}
impl FailureSignal for RecordingSignal<'_> {
    fn latch(&self, error: ExecutionError) {
        self.inner.latch(error);
    }
    fn failure(&self) -> Option<ExecutionError> {
        self.inner.failure()
    }
    fn token(&self) -> WakeToken {
        self.inner.token()
    }
    fn publish(&self) {
        self.publications.set(self.publications.get() + 1);
        self.inner.publish();
    }
    fn register(&self, observed: WakeToken) -> WaitRegistration {
        self.inner.register(observed)
    }
    fn take_wake(&self) -> bool {
        self.inner.take_wake()
    }
}

pub struct TimerApplication<'a> {
    driver: Driver<RecordingClock<'a>>,
    signal: RecordingSignal<'a>,
    steps: &'a Cell<usize>,
    machine: Machine<'static, InlineSchedulerStorage<8, 8>, NoDeferred>,
    gate: DeterministicGate<'static, 8, 8>,
    callbacks: Callbacks<'a>,
}

pub struct RecordingClock<'a> {
    inner: EmbassyClock,
    samples: &'a Cell<usize>,
}
impl Clock for RecordingClock<'_> {
    fn sample(&mut self) -> Result<ClockSample, ExecutionError> {
        self.samples.set(self.samples.get() + 1);
        self.inner.sample()
    }
}
impl AsRef<EmbassyClock> for RecordingClock<'_> {
    fn as_ref(&self) -> &EmbassyClock {
        &self.inner
    }
}

pub fn application<'a>(
    steps: &'a Cell<usize>,
    callbacks: &'a Cell<usize>,
    publications: &'a Cell<usize>,
    samples: &'a Cell<usize>,
    signal: &'a EmbassySignal,
) -> TimerApplication<'a> {
    let image =
        LocalScheduleView::new(EnclaveImageView::new(IMAGE.clone()).unwrap(), LOCAL).unwrap();
    let gate = DeterministicGate::new(image.reborrow(), super::EPOCH).unwrap();
    let storage = InlineSchedulerStorage::new(&image).unwrap();
    let profile = ExecutionProfile {
        epoch: super::EPOCH,
        pacing: Pacing::Native,
        physical_mapping: true,
        allow_execute_late: false,
    };
    let callbacks = Callbacks(callbacks);
    let mut machine = Machine::new(
        Prepared::new(image, profile, &callbacks, false).unwrap(),
        storage,
        NoDeferred,
    )
    .unwrap();
    machine.set_idle_policy(IdlePolicy::StopWhenIdle).unwrap();
    TimerApplication {
        driver: Driver::new(RecordingClock {
            inner: EmbassyClock::new(super::EPOCH),
            samples,
        }),
        signal: RecordingSignal {
            inner: signal,
            publications,
        },
        steps,
        machine,
        gate,
        callbacks,
    }
}

impl<'a> Application for TimerApplication<'a> {
    type Clock = RecordingClock<'a>;
    type Signal = RecordingSignal<'a>;
    fn step(&mut self) -> Result<DriverStep, ExecutionError> {
        self.steps.set(self.steps.get() + 1);
        self.driver.step(
            &mut self.machine,
            &mut self.gate,
            &self.signal,
            &mut self.callbacks,
        )
    }
    fn stop(&mut self, request: StopRequest) -> Result<(), ExecutionError> {
        self.machine.request_stop(request)
    }
    fn clock(&self) -> &Self::Clock {
        self.driver.clock()
    }
    fn signal(&self) -> &Self::Signal {
        &self.signal
    }
}
