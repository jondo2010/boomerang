//! External consumers inject concrete state and platform services through the public boundary.
#![cfg(not(any(
    feature = "reset-case",
    feature = "release-case",
    feature = "hosted-case",
    feature = "timer-case",
    feature = "modal-case",
    feature = "history-case",
    feature = "deadline-case"
)))]

use boomerang_runtime::{
    error::{ExecutionError, SetupError},
    execution::{
        application::Application,
        driver::{DriverStep, NoClock},
        failure::{DeterministicSignal, FailureSignal, WaitRegistration, WakeToken},
        setup::{ExecutionProfile, Pacing},
        timing::Clock,
    },
    sched::{lifecycle::StopRequest, machine::Terminal},
    time::{ClockSample, ExecutionEpoch},
};
use core::{cell::Cell, sync::atomic::Ordering};
use generated_runtime::{generated, node, OwnedState, INITIALIZERS, TRACE, TRACE_LEN};

fn profile() -> ExecutionProfile {
    ExecutionProfile {
        epoch: ExecutionEpoch(42),
        pacing: Pacing::Logical,
        physical_mapping: false,
        allow_execute_late: false,
    }
}

struct PlatformClock(u64);

impl Clock for PlatformClock {
    fn sample(&mut self) -> Result<ClockSample, ExecutionError> {
        Err(ExecutionError::Timing)
    }
}

struct PlatformSignal<const N: usize> {
    retained: DeterministicSignal,
    _storage: [u8; N],
}

impl<const N: usize> Default for PlatformSignal<N> {
    fn default() -> Self {
        Self {
            retained: DeterministicSignal::default(),
            _storage: [0; N],
        }
    }
}

impl<const N: usize> FailureSignal for PlatformSignal<N> {
    fn latch(&self, error: ExecutionError) {
        self.retained.latch(error);
    }
    fn failure(&self) -> Option<ExecutionError> {
        self.retained.failure()
    }
    fn token(&self) -> WakeToken {
        self.retained.token()
    }
    fn publish(&self) {
        self.retained.publish();
    }
    fn register(&self, observed: WakeToken) -> WaitRegistration {
        self.retained.register(observed)
    }
    fn take_wake(&self) -> bool {
        self.retained.take_wake()
    }
}

fn turn<A: Application>(app: &mut A) -> Result<DriverStep, ExecutionError> {
    app.step()
}

#[test]
fn named_factories_reach_authored_callbacks_and_platform_layouts() {
    let first = node::NodeState { own: OwnedState(1) };
    let second = node::NodeState {
        own: OwnedState(37),
    };
    let mut app = generated::Application::with_platform(
        profile(),
        PlatformClock(91),
        PlatformSignal::<64>::default(),
        generated::StateFactories {
            state_first: move || first,
            state_second: move || second,
        },
    )
    .unwrap();
    assert_eq!(INITIALIZERS.load(Ordering::SeqCst), 0);
    assert_eq!(Application::clock(&app).0, 91);

    for _ in 0..10000 {
        if app.executed_invocations() == 7 {
            break;
        }
        turn(&mut app).unwrap();
    }
    assert_eq!(app.executed_invocations(), 7);
    assert_eq!(TRACE_LEN.load(Ordering::SeqCst), 5);
    let records = core::array::from_fn::<_, 5, _>(|index| TRACE[index].load(Ordering::SeqCst));
    assert_eq!(
        records,
        [
            1u64 << 48,
            37u64 << 48,
            (37u64 << 48) | 7,
            (1u64 << 48) | (1 << 24) | 11,
            (1u64 << 48) | (5 << 24) | 9
        ]
    );
    Application::stop(
        &mut app,
        StopRequest::Graceful {
            delay: core::time::Duration::ZERO,
        },
    )
    .unwrap();
    let terminal = (0..10000).find_map(|_| match turn(&mut app).unwrap() {
        DriverStep::Terminal(terminal) => Some(terminal),
        _ => None,
    });
    assert_eq!(terminal, Some(Terminal::Graceful));
}

#[test]
fn incompatible_profile_skips_factories() {
    let calls = Cell::new(0);
    let factories = || generated::StateFactories {
        state_first: || {
            calls.set(calls.get() + 1);
            node::NodeState { own: OwnedState(4) }
        },
        state_second: || {
            calls.set(calls.get() + 1);
            node::NodeState { own: OwnedState(5) }
        },
    };
    let rejected = generated::Application::with_platform(
        ExecutionProfile {
            allow_execute_late: true,
            ..profile()
        },
        NoClock,
        DeterministicSignal::default(),
        factories(),
    );
    assert!(matches!(rejected, Err(SetupError::Unsupported { .. })));
    assert_eq!(calls.get(), 0);
}

#[test]
fn injected_signal_retains_first_failure_through_public_application() {
    let signal = PlatformSignal::<0>::default();
    let borrowed: &dyn FailureSignal = &signal;
    let mut app = generated::Application::with_platform(
        profile(),
        NoClock,
        borrowed,
        generated::StateFactories {
            state_first: || node::NodeState { own: OwnedState(4) },
            state_second: || node::NodeState { own: OwnedState(5) },
        },
    )
    .unwrap();
    let observed = FailureSignal::token(Application::signal(&app));
    assert_eq!(
        FailureSignal::register(Application::signal(&app), observed),
        WaitRegistration::Armed
    );
    FailureSignal::publish(Application::signal(&app));
    assert_eq!(
        FailureSignal::register(Application::signal(&app), observed),
        WaitRegistration::Ready
    );
    assert!(FailureSignal::take_wake(Application::signal(&app)));
    assert!(!FailureSignal::take_wake(Application::signal(&app)));
    FailureSignal::latch(Application::signal(&app), ExecutionError::Platform);
    borrowed.latch(ExecutionError::Timing);
    assert!(FailureSignal::take_wake(Application::signal(&app)));
    assert!(!FailureSignal::take_wake(Application::signal(&app)));
    assert_eq!(
        FailureSignal::failure(Application::signal(&app)),
        Some(ExecutionError::Platform)
    );
    let terminal = (0..10000).find_map(|_| match turn(&mut app).unwrap() {
        DriverStep::Terminal(terminal) => Some(terminal),
        _ => None,
    });
    assert_eq!(terminal, Some(Terminal::Failed(ExecutionError::Platform)));
    assert_eq!(borrowed.failure(), Some(ExecutionError::Platform));
}

#[test]
fn runtime_owner_rejects_profile_before_binding_factory() {
    use boomerang_runtime::execution::application::instantiate;
    let calls = Cell::new(0);
    let rejected = instantiate::<generated::Definition, _, _>(
        ExecutionProfile {
            allow_execute_late: true,
            ..profile()
        },
        NoClock,
        DeterministicSignal::default(),
        |_| {
            calls.set(calls.get() + 1);
            panic!("binding factory ran before profile validation")
        },
    );
    assert!(matches!(
        rejected,
        Err(SetupError::Unsupported {
            capability: "execute-late permission"
        })
    ));
    assert_eq!(calls.get(), 0);
}
