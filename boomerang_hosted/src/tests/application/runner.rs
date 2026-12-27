//! Native adapter tests distinguish unresolved prerequisites from terminal evidence.
use crate::{run, NativeClock, RunOutcome};
use boomerang_runtime::{
    error::ExecutionError,
    execution::{application::Application, driver::DriverStep, failure::WaitRegistration},
    sched::machine::{Terminal, WaitSet},
};
use boomerang_runtime::{
    execution::{failure::DeterministicSignal, timing::Clock},
    sched::lifecycle::StopRequest,
    time::{ClockSample, ExecutionEpoch},
};

/// Scripted driver steps exercise only platform wait handling.
struct Script {
    /// Actual native clock used by supported physical waits.
    clock: NativeClock,
    signal: DeterministicSignal,
    /// Remaining bounded scripted platform results.
    turns: std::collections::VecDeque<DriverStep>,
}
impl Application for Script {
    type Clock = NativeClock;
    type Signal = DeterministicSignal;
    fn stop(&mut self, _: StopRequest) -> Result<(), ExecutionError> {
        Ok(())
    }
    fn signal(&self) -> &Self::Signal {
        &self.signal
    }
    /// Move one exact driver result without introducing scheduling decisions.
    fn step(&mut self) -> Result<DriverStep, ExecutionError> {
        Ok(self
            .turns
            .pop_front()
            .expect("unexpected extra driver turn"))
    }
    /// Borrow the script's execution clock.
    fn clock(&self) -> &NativeClock {
        &self.clock
    }
}

#[test]
fn input_and_resource_waits_return_without_spinning() {
    let waits = [
        WaitSet {
            input: true,
            ..Default::default()
        },
        WaitSet {
            capacity: true,
            ..Default::default()
        },
        WaitSet {
            effects: true,
            ..Default::default()
        },
        WaitSet {
            lifecycle: true,
            ..Default::default()
        },
    ];
    for wait in waits {
        let mut script = Script {
            signal: DeterministicSignal::default(),
            clock: NativeClock::new().bind(ExecutionEpoch(1)),
            turns: [DriverStep::Pending {
                wait,
                registration: WaitRegistration::Armed,
            }]
            .into(),
        };
        assert!(matches!(
            run(&mut script).unwrap(),
            RunOutcome::Pending { .. }
        ));
        assert!(script.turns.is_empty());
    }
}

#[test]
fn native_waits_preserve_epoch_and_actual_terminal_classification() {
    let epoch = ExecutionEpoch(1);
    let mut clock = NativeClock::new().bind(epoch);
    let first = clock.sample().unwrap();
    let second = clock.sample().unwrap();
    assert_eq!(first.epoch, epoch);
    assert!(second.elapsed >= first.elapsed);
    assert_eq!(
        clock.wait_until(ClockSample {
            epoch: ExecutionEpoch(2),
            elapsed: first.elapsed
        }),
        Err(ExecutionError::Timing)
    );
    let mut script = Script {
        signal: DeterministicSignal::default(),
        clock,
        turns: [
            DriverStep::Continue,
            DriverStep::Pending {
                wait: WaitSet {
                    physical_release: Some(first),
                    ..Default::default()
                },
                registration: WaitRegistration::Armed,
            },
            DriverStep::Pending {
                wait: WaitSet {
                    active_invocation: true,
                    physical_release: Some(second),
                    ..Default::default()
                },
                registration: WaitRegistration::Armed,
            },
            DriverStep::Terminal(Terminal::Failed(ExecutionError::Platform)),
        ]
        .into(),
    };
    assert!(matches!(
        run(&mut script).unwrap(),
        RunOutcome::Terminal(Terminal::Failed(ExecutionError::Platform))
    ));
}

#[test]
fn published_wakes_recheck_before_wait_or_return() {
    for physical in [false, true] {
        let clock = NativeClock::new().bind(ExecutionEpoch(1));
        let mut script = Script {
            signal: DeterministicSignal::default(),
            clock,
            turns: [
                DriverStep::Pending {
                    wait: WaitSet {
                        input: !physical,
                        physical_release: physical.then_some(ClockSample {
                            epoch: ExecutionEpoch(2),
                            elapsed: core::time::Duration::MAX,
                        }),
                        ..Default::default()
                    },
                    registration: WaitRegistration::Ready,
                },
                DriverStep::Terminal(Terminal::Failed(ExecutionError::Platform)),
            ]
            .into(),
        };
        assert!(matches!(
            run(&mut script).unwrap(),
            RunOutcome::Terminal(Terminal::Failed(ExecutionError::Platform))
        ));
    }
}
