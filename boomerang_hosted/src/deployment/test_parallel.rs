//! Hosted batch execution through the production runner.

use crate::{
    test_support::{clock, images, options, Definition},
    DeploymentRunner, FailureCause, NativeClock, WorkerPhase,
};
use boomerang_runtime::{
    error::ExecutionError,
    execution::{
        application::ApplicationDefinition,
        driver::{
            Bindings, CallbackAccess, CallbackFrame, CallbackResult, FrameBindings, FrameSession,
        },
        ingress::{IngressBacking, IngressBinding},
        invocation::{ActualInvocation, CallbackOutcome, Command, Invocation},
        setup::{BindingRegistry, Pacing},
    },
    sched::{effects::EffectPolicy, lifecycle::DriverRelease, machine::Machine},
    storage::{
        scheduler::{InlineSchedulerStorage, SchedulerStorage},
        PayloadHandle,
    },
    time::ExecutionEpoch,
};
use boomerang_runtime_types::image::*;
use std::{
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
use tinymap::{IndexSpan, Key, SliceRange, TinyMapRef};

/// Three reactions share a timer. The first and third share reactor ownership.
struct BatchDefinition;

impl BindingRegistry for BatchDefinition {
    fn kind(&self, slot: BindingSlotIndex) -> Option<BindingKind> {
        images::Bindings.kind(slot)
    }
}

impl ApplicationDefinition for BatchDefinition {
    const REGISTRY: &'static Self = &Self;
    type Storage = InlineSchedulerStorage<8, 8, 3>;
    type Gate = IngressBacking<'static, u32, 2, 2>;
    type Bindings = TestBindings;
    const ALLOW_EXECUTE_LATE: bool = false;

    fn schedule() -> LocalScheduleView<'static> {
        const FIRST: ReactorIndex = ReactorIndex::new(0);
        const SECOND: ReactorIndex = ReactorIndex::new(1);
        const FIRST_SCOPE: ScopeIndex = ScopeIndex::new(0);
        const SECOND_SCOPE: ScopeIndex = ScopeIndex::new(1);
        const fn empty<T>() -> SliceRange<T> {
            SliceRange::new(0, 0)
        }

        const fn reaction(reactor: ReactorIndex, scope: ScopeIndex) -> ReactionImage {
            ReactionImage::new(
                reactor,
                scope,
                0,
                BindingSlotIndex::new(1),
                empty(),
                empty(),
                empty(),
                empty(),
            )
        }

        static REACTORS: [ReactorImage; 2] = [
            ReactorImage::new(
                BindingSlotIndex::new(0),
                StateSlotIndex::new(0),
                FIRST_SCOPE,
                IndexSpan::new(0, 0),
                None,
                None,
            ),
            ReactorImage::new(
                BindingSlotIndex::new(0),
                StateSlotIndex::new(1),
                SECOND_SCOPE,
                IndexSpan::new(0, 0),
                None,
                None,
            ),
        ];
        static SCOPES: [ScopeImage; 2] = [
            ScopeImage::new(
                None,
                FIRST,
                None,
                SliceRange::new(0, 1),
                empty(),
                empty(),
                empty(),
                empty(),
                empty(),
            ),
            ScopeImage::new(
                None,
                SECOND,
                None,
                SliceRange::new(1, 1),
                empty(),
                empty(),
                empty(),
                empty(),
                empty(),
            ),
        ];
        static ACTIONS: [ActionImage; 1] = [ActionImage::new(
            FIRST_SCOPE,
            ActionSlotIndex::new(0),
            ActionTiming::Timer { period_nanos: None },
            SliceRange::new(0, 3),
            None,
        )];
        static REACTIONS: [ReactionImage; 3] = [
            reaction(FIRST, FIRST_SCOPE),
            reaction(SECOND, SECOND_SCOPE),
            reaction(FIRST, FIRST_SCOPE),
        ];
        static TRIGGERS: [LevelReactionImage; 3] = [
            LevelReactionImage::new(0, ReactionIndex::new(0)),
            LevelReactionImage::new(0, ReactionIndex::new(1)),
            LevelReactionImage::new(0, ReactionIndex::new(2)),
        ];
        static BOUNDS: StorageBounds = StorageBounds::new(2, 1, 3, 0, 0, 0);
        static LOCAL: LocalScheduleImage<'static> = LocalScheduleImage {
            reactions: TinyMapRef::from_slice(&[images::POLICY; 3]),
            action_dependants: TinyMapRef::from_slice(&[SliceRange::new(0, 2)]),
            reaction_dependants: TinyMapRef::from_slice(&[
                SliceRange::new(0, 1),
                SliceRange::new(1, 1),
                SliceRange::new(0, 1),
            ]),
            dependants: &[FIRST, SECOND],
            capacities: LocalCapacityImage {
                active_invocations: 3,
                ..images::CAPACITIES
            },
        };
        let image = EnclaveImageView::new(EnclaveImage {
            reactors: TinyMapRef::from_slice(&REACTORS),
            scopes: TinyMapRef::from_slice(&SCOPES),
            actions: TinyMapRef::from_slice(&ACTIONS),
            reactions: TinyMapRef::from_slice(&REACTIONS),
            reaction_triggers: &TRIGGERS,
            scope_descendants: &[FIRST_SCOPE, SECOND_SCOPE],
            storage_bounds: &BOUNDS,
            ..images::IMAGE.clone()
        })
        .unwrap();
        LocalScheduleView::new(image, LOCAL).unwrap()
    }

    fn storage() -> Result<Self::Storage, ExecutionError> {
        Self::Storage::new(&Self::schedule())
    }

    fn admission(
        local: LocalScheduleView<'static>,
        epoch: ExecutionEpoch,
    ) -> Result<Self::Gate, ExecutionError> {
        Self::Gate::new(local, epoch)
    }
}

/// Test callback captured by either the Enclave or a helper thread.
type Callback = Box<dyn FnMut() + Send>;

/// Binding owner that supplies three independently addressable callbacks.
struct TestBindings([Callback; 3]);

impl Bindings<()> for TestBindings {
    fn invoke<S: SchedulerStorage, E: EffectPolicy<Permits = ()>>(
        &mut self,
        selected: ReactionIndex,
        _: CallbackAccess<'_, ()>,
        _: &Machine<'_, S, E>,
    ) -> CallbackOutcome {
        (self.0[selected.index()])();
        CallbackOutcome::unit()
    }

    fn commands(&mut self) -> &mut [Option<Command>] {
        &mut []
    }

    fn release(&mut self, _: PayloadHandle) {
        unreachable!("fixture has no payloads");
    }

    fn release_driver(&mut self) -> DriverRelease {
        DriverRelease::Complete
    }
}

impl IngressBinding<u32> for TestBindings {
    fn insert_ingress(
        &mut self,
        _: ActionIndex,
        value: u32,
    ) -> Result<PayloadHandle, (ExecutionError, u32)> {
        Err((ExecutionError::Invocation, value))
    }
}

/// A borrowed test callback with no commands.
struct TestFrame<'a>(&'a mut Callback);

impl CallbackFrame for TestFrame<'_> {
    type Journal = ();

    fn run(self, _: &mut (), _: &mut impl FnMut(ExecutionError)) -> CallbackOutcome {
        (self.0)();
        CallbackOutcome::unit()
    }
}

/// One borrow for each fixture callback.
struct Session<'a>([Option<&'a mut Callback>; 3]);

impl<'a> FrameSession<'a> for Session<'a> {
    type Frame = TestFrame<'a>;

    fn prepare<S: SchedulerStorage, E: EffectPolicy<Permits = ()>>(
        &mut self,
        _: &'a Machine<'_, S, E>,
        ticket: &Invocation<()>,
        _: ActualInvocation,
    ) -> Result<Self::Frame, ExecutionError> {
        self.0[ticket.reaction().index()]
            .take()
            .map(TestFrame)
            .ok_or(ExecutionError::Invocation)
    }
}

impl FrameBindings for TestBindings {
    type Journal = ();
    type Frame<'a> = TestFrame<'a>;
    type Session<'a> = Session<'a>;

    fn frame_session(&mut self) -> Self::Session<'_> {
        Session(self.0.each_mut().map(Some))
    }

    fn frame_result<'a>(
        &'a mut self,
        _: Option<&'a mut Self::Journal>,
    ) -> impl CallbackResult + 'a {
    }
}

/// Conflicting ownership serializes the third callback after two overlapping callbacks.
#[test]
fn production_registration_runs_independent_callbacks_at_the_native_release() {
    let mut profile = images::profile();
    profile.pacing = Pacing::Native;
    profile.physical_mapping = true;
    let origin = Instant::now();
    let release = origin + Duration::from_millis(50);
    let clock = NativeClock::new()
        .bind(profile.epoch)
        .with_origin_for_test(origin);
    let (first_send, first_recv) = crossbeam_channel::bounded(1);
    let (second_send, second_recv) = crossbeam_channel::bounded(1);
    let history = Arc::new(Mutex::new(Vec::new()));
    let first_history = Arc::clone(&history);
    let second_history = Arc::clone(&history);
    let third_history = Arc::clone(&history);
    let mut runner = DeploymentRunner::new(options());
    runner
        .add_parallel_with_resources::<BatchDefinition, _, _, 3, 4>(
            profile,
            clock,
            3,
            |_| Ok(()),
            move |_, ()| {
                let owner = thread::current().id();
                Ok(TestBindings([
                    Box::new(move || {
                        assert!(Instant::now() >= release);
                        assert_ne!(thread::current().id(), owner);
                        first_send.send(()).unwrap();
                        second_recv.recv_timeout(Duration::from_secs(2)).unwrap();
                        first_history.lock().unwrap().push(0);
                    }),
                    Box::new(move || {
                        assert!(Instant::now() >= release);
                        assert_ne!(thread::current().id(), owner);
                        second_send.send(()).unwrap();
                        first_recv.recv_timeout(Duration::from_secs(2)).unwrap();
                        second_history.lock().unwrap().push(1);
                    }),
                    Box::new(move || {
                        assert_eq!(thread::current().id(), owner);
                        third_history.lock().unwrap().push(2);
                    }),
                ]))
            },
        )
        .unwrap();

    let report = runner.run();

    assert_eq!(report.failure, None);
    assert!(report
        .workers
        .values()
        .all(|worker| worker.joined && worker.execution.cleanup_complete));
    let mut actual = history.lock().unwrap().clone();
    assert_eq!(actual.pop(), Some(2));
    actual.sort_unstable();
    assert_eq!(actual, [0, 1]);
}

/// An impossible driver configuration fails before binding resource construction or factory release.
#[test]
fn driver_capacity_failure_precedes_binding_construction() {
    let profile = images::profile();
    let mut runner = DeploymentRunner::new(options());
    runner
        .add_parallel_with_resources::<Definition<0>, (), TestBindings, 2, 4>(
            profile,
            clock(),
            2,
            |_| panic!("preflight accepted a width outside the image"),
            |_, ()| panic!("preflight allowed the state factory"),
        )
        .unwrap();

    let failure = runner.run().failure.unwrap();
    assert_eq!(failure.operation, WorkerPhase::Preflight);
    assert_eq!(
        failure.cause,
        FailureCause::Runtime(ExecutionError::Capacity {
            resource: "compiled invocation slots"
        }),
    );
}
