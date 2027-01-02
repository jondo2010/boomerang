//! Execution-loop tests over real machines, cooperative clocks, and retained failure signals.
//!
//! The binding fixtures supply callback outcomes and release behavior without changing the machine's selection logic.
//! The cases cover pending tickets, clock wakes, first-cause ordering, graceful stop, and wakeable idle.
use super::*;
use crate::{
    execution::{failure::DeterministicSignal, setup::Prepared},
    sched::{admission::DeterministicGate, effects::NoDeferred, lifecycle::*},
    storage::scheduler::InlineSchedulerStorage,
    test_support::images::*,
    time::Tag,
};
use core::time::Duration;

#[test]
fn report_buffer_reuses_consumed_slots_without_overwriting_rejected_commands() {
    use crate::execution::invocation::InvocationBuffer;
    use boomerang_runtime_types::image::{ModeEffectImage, ModeIndex, TransitionKind};
    let command = |index| {
        Command::Mode(ModeEffectImage {
            target: ModeIndex::new(index),
            transition: TransitionKind::Reset,
        })
    };
    let mut buffer = InvocationBuffer::<3>::default();
    for index in 0..3 {
        buffer.push(command(index)).unwrap();
    }
    assert!(
        matches!(buffer.push(command(9)), Err(Command::Mode(effect)) if effect.target == ModeIndex::new(9))
    );
    // A rejected report leaves all commands owned by the buffer.
    assert_eq!(buffer.commands().iter().flatten().count(), 3);
    assert!(buffer.push(command(8)).is_err());
    // Partial transfer leaves one command in its original position.
    let slots = buffer.commands();
    slots[0].take();
    slots[2].take();
    buffer.push(command(4)).unwrap();
    buffer.push(command(5)).unwrap();
    let values = buffer
        .commands()
        .iter()
        .map(|entry| match entry {
            Some(Command::Mode(effect)) => effect.target.as_u32(),
            _ => panic!("retained mode command"),
        })
        .collect::<std::vec::Vec<_>>();
    assert_eq!(values, [4, 1, 5]);
    for slot in buffer.commands() {
        slot.take();
    }
    buffer.push(command(6)).unwrap();
    assert!(
        matches!(buffer.commands()[0], Some(Command::Mode(effect)) if effect.target == ModeIndex::new(6))
    );
    let mut empty = InvocationBuffer::<0>::default();
    assert!(empty.push(command(7)).is_err());
}
/// Scripted callback trace and driver-release behavior for driver tests.
struct Trace {
    /// Observed selected reactions and logical invocation tags.
    entries: std::vec::Vec<(u32, Tag)>,
    /// Empty bounded callback journal for driver scenarios.
    commands: [Option<Command>; 0],
    /// Current-tag unit action presence observed by each callback.
    presence: std::vec::Vec<std::vec::Vec<bool>>,
    /// Scripted nonblocking device-release result.
    release: DriverRelease,
}
impl Default for Trace {
    /// Creates an empty callback trace with immediate driver release.
    fn default() -> Self {
        Self {
            entries: std::vec::Vec::new(),
            commands: [],
            presence: std::vec::Vec::new(),
            release: DriverRelease::Complete,
        }
    }
}
impl<P> super::Bindings<P> for Trace {
    /// Records the selected reaction and its logical tag without staging commands.
    fn invoke<S: SchedulerStorage, E: EffectPolicy<Permits = P>>(
        &mut self,
        selected: ReactionIndex,
        access: crate::execution::driver::CallbackAccess<'_, P>,
        machine: &Machine<'_, S, E>,
    ) -> CallbackOutcome {
        self.presence.push(
            machine
                .image()
                .enclave()
                .actions()
                .keys()
                .map(|action| machine.action_present(action, access.tag()))
                .collect(),
        );
        self.entries.push((selected.as_u32(), access.tag()));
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
        self.release
    }
}
/// Verifies that graceful stop suppresses recurrence and executes shutdown once.
#[test]
fn graceful_stop_suppresses_recurrence_and_executes_shutdown_once() {
    let image = shutdown_timer();
    let mut gate = DeterministicGate::<8, 8>::new(image.reborrow(), profile().epoch).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(&image).unwrap();
    let mut machine = Machine::new(
        Prepared::new(image, profile(), &Bindings, false).unwrap(),
        storage,
        NoDeferred,
    )
    .unwrap();
    machine
        .request_stop(StopRequest::Graceful {
            delay: Duration::from_nanos(18),
        })
        .unwrap();
    machine
        .request_stop(StopRequest::Graceful {
            delay: Duration::from_nanos(13),
        })
        .unwrap();
    let signal = DeterministicSignal::default();
    let mut driver = Driver::new(NoClock);
    let mut trace = Trace::default();
    for _ in 0..10000 {
        if let DriverStep::Terminal(terminal) = driver
            .step(&mut machine, &mut gate, &signal, &mut trace)
            .unwrap()
        {
            assert_eq!(terminal, Terminal::Graceful);
            assert_eq!(
                trace.presence,
                [[true, false], [true, false], [false, true]]
            );
            assert_eq!(
                trace.entries,
                [
                    (0, Tag::new(Duration::from_nanos(5), 0)),
                    (0, Tag::new(Duration::from_nanos(10), 0)),
                    (1, Tag::new(Duration::from_nanos(13), 0))
                ]
            );
            assert!(matches!(
                driver
                    .step(&mut machine, &mut gate, &signal, &mut trace)
                    .unwrap(),
                DriverStep::Terminal(Terminal::Graceful)
            ));
            return;
        }
    }
    panic!("graceful stop did not finish");
}
/// Verifies that logical execution reads no clock and idle remains wakeable.
#[test]
fn logical_execution_reads_no_clock_and_idle_remains_wakeable() {
    let image = local();
    let mut gate = DeterministicGate::<8, 8>::new(image.reborrow(), profile().epoch).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(&image).unwrap();
    let mut machine = Machine::new(
        Prepared::new(image, profile(), &Bindings, false).unwrap(),
        storage,
        NoDeferred,
    )
    .unwrap();
    let signal = DeterministicSignal::default();
    let mut driver = Driver::new(NoClock);
    let mut trace = Trace::default();
    for _ in 0..10000 {
        if let DriverStep::Pending { .. } = driver
            .step(&mut machine, &mut gate, &signal, &mut trace)
            .unwrap()
        {
            assert_eq!(trace.entries.len(), 1);
            assert_eq!(machine.lifecycle(), LifecycleState::Idle);
            signal.latch(ExecutionError::Platform);
            let wait = super::super::failure::WaitHandle::new(&signal);
            assert_eq!(wait.failure(), Some(ExecutionError::Platform));
            return;
        }
    }
    panic!("idle wait did not appear");
}
/// Verifies that stop when idle reaches a stable terminal result.
#[test]
fn stop_when_idle_reaches_a_stable_terminal_result() {
    let image = local();
    let mut gate = DeterministicGate::<8, 8>::new(image.reborrow(), profile().epoch).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(&image).unwrap();
    let mut machine = Machine::new(
        Prepared::new(image, profile(), &Bindings, false).unwrap(),
        storage,
        NoDeferred,
    )
    .unwrap();
    machine.set_idle_policy(IdlePolicy::StopWhenIdle).unwrap();
    let signal = DeterministicSignal::default();
    let mut driver = Driver::new(NoClock);
    let mut trace = Trace::default();
    for _ in 0..10000 {
        if let DriverStep::Terminal(terminal) = driver
            .step(&mut machine, &mut gate, &signal, &mut trace)
            .unwrap()
        {
            assert_eq!(terminal, Terminal::Idle);
            assert_eq!(trace.entries.len(), 1);
            return;
        }
    }
    panic!("idle stop did not finish");
}
/// Verifies that abort precedes a pending graceful request.
#[test]
fn abort_precedes_a_pending_graceful_request() {
    let image = shutdown_timer();
    let mut gate = DeterministicGate::<8, 8>::new(image.reborrow(), profile().epoch).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(&image).unwrap();
    let mut machine = Machine::new(
        Prepared::new(image, profile(), &Bindings, false).unwrap(),
        storage,
        NoDeferred,
    )
    .unwrap();
    machine
        .request_stop(StopRequest::Graceful {
            delay: Duration::from_nanos(13),
        })
        .unwrap();
    machine.request_stop(StopRequest::Abort).unwrap();
    let signal = DeterministicSignal::default();
    let mut driver = Driver::new(NoClock);
    let mut trace = Trace::default();
    for _ in 0..10000 {
        if let DriverStep::Terminal(terminal) = driver
            .step(&mut machine, &mut gate, &signal, &mut trace)
            .unwrap()
        {
            assert_eq!(terminal, Terminal::Aborted);
            assert!(trace.entries.is_empty());
            return;
        }
    }
    panic!("abort did not finish");
}

/// Verifies that a physically held ticket remains cancelable before callback entry.
#[test]
fn physical_wait_resumes_or_cancels_the_original_callback() {
    /// Scripted test clock that returns one externally controlled sample.
    struct Fixed(#[doc = "Clock sample returned on each test read."] ClockSample);
    impl Clock for Fixed {
        /// Returns the externally controlled test sample without advancing time.
        fn sample(&mut self) -> Result<ClockSample, ExecutionError> {
            Ok(self.0)
        }
    }
    for abort in [false, true] {
        let image = local();
        let options = crate::execution::setup::ExecutionProfile {
            physical_mapping: true,
            pacing: crate::execution::setup::Pacing::Native,
            ..profile()
        };
        let mut gate = DeterministicGate::<8, 8>::new(image.reborrow(), options.epoch).unwrap();
        let storage = InlineSchedulerStorage::<8, 8>::new(&image).unwrap();
        let mut machine = Machine::new(
            Prepared::new(image, options, &Bindings, false).unwrap(),
            storage,
            NoDeferred,
        )
        .unwrap();
        let signal = DeterministicSignal::default();
        let mut driver = Driver::new(Fixed(ClockSample {
            epoch: options.epoch,
            elapsed: Duration::ZERO,
        }));
        let mut trace = Trace::default();
        let mut release = None;
        for _ in 0..10000 {
            if let DriverStep::Pending { wait, .. } = driver
                .step(&mut machine, &mut gate, &signal, &mut trace)
                .unwrap()
            {
                if wait.physical_release.is_some() {
                    release = wait.physical_release;
                    break;
                }
            }
        }
        let release = release.expect("callback must wait for physical release");
        assert!(trace.entries.is_empty());
        // Sleeping on a future ticket must preserve established progress through earlier logical times.
        assert_eq!(
            machine.completion(
                crate::sched::progress::CompletionScope::Enclave,
                crate::time::ProgressBound::ThroughTime(Duration::ZERO),
            ),
            crate::sched::progress::Completion::Complete,
        );
        // A suspended driver can be presented with another machine at the same reaction and tag.
        let foreign_profile = crate::execution::setup::ExecutionProfile {
            epoch: crate::time::ExecutionEpoch(options.epoch.0 + 1),
            ..options
        };
        let view = local();
        let mut other_gate =
            DeterministicGate::<8, 8>::new(view.reborrow(), foreign_profile.epoch).unwrap();
        let storage = InlineSchedulerStorage::<8, 8>::new(&view).unwrap();
        let mut other = Machine::new(
            Prepared::new(view, foreign_profile, &Bindings, false).unwrap(),
            storage,
            NoDeferred,
        )
        .unwrap();
        let ticket = (0..1000)
            .find_map(|_| match other.advance(&mut other_gate).unwrap() {
                crate::sched::machine::Transition::Dispatch(ticket) => Some(ticket),
                _ => None,
            })
            .unwrap();
        assert!(matches!(
            driver.step(&mut other, &mut other_gate, &signal, &mut trace),
            Err(ExecutionError::StaleIdentity)
        ));
        assert!(signal.failure().is_none());
        assert!(trace.entries.is_empty());
        let expected = (ticket.reaction().as_u32(), ticket.tag());
        other.cancel_invocation(ticket).unwrap();
        if !abort {
            driver.clock_mut().0 = release;
            for _ in 0..1000 {
                driver
                    .step(&mut machine, &mut gate, &signal, &mut trace)
                    .unwrap();
                if !trace.entries.is_empty() {
                    break;
                }
            }
            assert_eq!(trace.entries, [expected]);
            continue;
        }
        machine.request_stop(StopRequest::Abort).unwrap();
        let mut terminated = false;
        for _ in 0..10000 {
            if let DriverStep::Terminal(terminal) = driver
                .step(&mut machine, &mut gate, &signal, &mut trace)
                .unwrap()
            {
                assert_eq!(terminal, Terminal::Aborted);
                terminated = true;
                assert!(trace.entries.is_empty());
                break;
            }
        }
        assert!(terminated);
    }
}

/// Verifies that a clock wake refreshes completion before wait registration.
#[test]
fn a_clock_wake_refreshes_completion_before_wait_registration() {
    use crate::sched::progress::{Completion, CompletionScope};
    use crate::time::ProgressBound;
    /// Scripted test clock that returns one externally controlled sample.
    struct Fixed(#[doc = "Clock sample returned on each test read."] ClockSample);
    impl Clock for Fixed {
        /// Returns the externally controlled test sample without advancing time.
        fn sample(&mut self) -> Result<ClockSample, ExecutionError> {
            Ok(self.0)
        }
    }
    let image = native();
    let options = crate::execution::setup::ExecutionProfile {
        physical_mapping: true,
        ..profile()
    };
    let mut gate = DeterministicGate::<8, 8>::new(image.reborrow(), options.epoch).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(&image).unwrap();
    let mut machine = Machine::new(
        Prepared::new(image, options, &NativeBindings, false).unwrap(),
        storage,
        NoDeferred,
    )
    .unwrap();
    let signal = DeterministicSignal::default();
    let mut driver = Driver::new(Fixed(ClockSample {
        epoch: options.epoch,
        elapsed: Duration::ZERO,
    }));
    let mut trace = Trace::default();
    for _ in 0..10000 {
        if matches!(
            driver
                .step(&mut machine, &mut gate, &signal, &mut trace)
                .unwrap(),
            DriverStep::Pending { .. }
        ) {
            break;
        }
    }
    driver.clock_mut().0.elapsed = Duration::from_nanos(100);
    signal.publish();
    for _ in 0..10000 {
        if matches!(
            driver
                .step(&mut machine, &mut gate, &signal, &mut trace)
                .unwrap(),
            DriverStep::Pending { .. }
        ) {
            assert_eq!(
                machine.completion(
                    CompletionScope::Enclave,
                    ProgressBound::ThroughTime(Duration::from_nanos(50))
                ),
                Completion::Complete
            );
            return;
        }
    }
    panic!("clock wake did not reach a fresh wait");
}

/// Verifies that a latched failure precedes a failing clock.
#[test]
fn a_latched_failure_precedes_a_failing_clock() {
    let image = local();
    let options = crate::execution::setup::ExecutionProfile {
        physical_mapping: true,
        ..profile()
    };
    let mut gate = DeterministicGate::<8, 8>::new(image.reborrow(), options.epoch).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(&image).unwrap();
    let mut machine = Machine::new(
        Prepared::new(image, options, &Bindings, false).unwrap(),
        storage,
        NoDeferred,
    )
    .unwrap();
    let signal = DeterministicSignal::default();
    signal.latch(ExecutionError::Platform);
    let mut driver = Driver::new(NoClock);
    let mut trace = Trace::default();
    assert_eq!(
        driver
            .step(&mut machine, &mut gate, &signal, &mut trace)
            .unwrap_err(),
        ExecutionError::Timing
    );
    assert_eq!(machine.failure, Some(ExecutionError::Platform));
    assert_eq!(signal.failure(), Some(ExecutionError::Platform));
}

/// Checks the portable handoff without a native callback wrapper.
#[test]
fn failure_rejects_callback_commands_before_releasing_payloads() {
    use crate::{
        sched::effects::{DirectOutcome, OutputOutcome},
        storage::{inline_table, InlineTable, PayloadPool, PayloadSlot, Slot},
    };
    struct ReportingBody<'a> {
        signal: &'a DeterministicSignal,
        outcome: CallbackOutcome,
        expected: ExecutionError,
        commands: [Option<Command>; 1],
        pool: PayloadPool<u8, InlineTable<PayloadSlot, Slot<u8>, 1>>,
        released: bool,
        invoked: bool,
        typed: bool,
        staged: Option<u8>,
        stream: bool,
    }
    impl super::Bindings<()> for ReportingBody<'_> {
        fn invoke<S: SchedulerStorage, E: EffectPolicy<Permits = ()>>(
            &mut self,
            _: ReactionIndex,
            _: crate::execution::driver::CallbackAccess<'_, ()>,
            _: &Machine<'_, S, E>,
        ) -> CallbackOutcome {
            if self.typed {
                self.staged = Some(42);
            } else {
                self.commands[0] = Some(Command::Schedule {
                    action: boomerang_runtime_types::image::ActionIndex::new(0),
                    delay: Duration::ZERO,
                    payload: Some(self.pool.insert(42).unwrap()),
                });
            }
            self.invoked = true;
            if self.expected == ExecutionError::Platform {
                self.signal.latch(ExecutionError::Platform);
            }
            self.outcome
        }
        fn commands(&mut self) -> &mut [Option<Command>] {
            assert_eq!(self.signal.failure(), Some(self.expected));
            &mut self.commands
        }
        fn release(&mut self, payload: PayloadHandle) {
            assert_eq!(self.signal.failure(), Some(self.expected));
            assert_eq!(self.pool.take(payload), Ok(42));
            assert!(!self.released);
            self.released = true;
        }
        fn release_driver(&mut self) -> DriverRelease {
            DriverRelease::Complete
        }
        fn result(&mut self) -> impl CallbackResult + '_ {
            self
        }
    }
    impl CallbackResult for &mut ReportingBody<'_> {
        fn preflight(
            &mut self,
            validate: impl FnOnce(
                &mut dyn ExactSizeIterator<Item = CommandEffect>,
            ) -> Result<(), ExecutionError>,
        ) -> Result<(), ExecutionError> {
            assert!(self.typed);
            let effect = if self.expected == ExecutionError::Invocation && !self.stream {
                CommandEffect::SetPort(boomerang_runtime_types::image::PortIndex::new(0))
            } else {
                CommandEffect::Schedule {
                    action: boomerang_runtime_types::image::ActionIndex::new(0),
                    delay: Duration::ZERO,
                }
            };
            let result = validate(&mut core::iter::once(effect));
            if self.expected == ExecutionError::Invocation && !self.stream {
                assert_eq!(result, Err(ExecutionError::Invocation));
                return Ok(());
            }
            result
        }

        fn prepare_into(
            &mut self,
            mut emit: impl FnMut(Command) -> Result<(), Command>,
            mut reject: impl FnMut(ExecutionError),
        ) -> Result<bool, ExecutionError> {
            if !self.stream {
                return Ok(false);
            }
            let value = self.staged.take().unwrap();
            if self.expected == ExecutionError::Invocation {
                let result = emit(Command::SetPort {
                    port: boomerang_runtime_types::image::PortIndex::new(0),
                    payload: self.pool.insert(value).unwrap(),
                });
                let Err(Command::SetPort { payload, .. }) = result else {
                    panic!("a different effect bypassed the validated plan");
                };
                reject(self.expected);
                super::Bindings::release(*self, payload);
                return Err(self.expected);
            }
            emit(Command::Schedule {
                action: boomerang_runtime_types::image::ActionIndex::new(0),
                delay: Duration::ZERO,
                payload: Some(self.pool.insert(value).unwrap()),
            })
            .unwrap();
            Err(self.expected)
        }

        fn prepare(&mut self, _reject: impl FnMut(ExecutionError)) -> Result<(), ExecutionError> {
            assert!(self.typed);
            assert_eq!(self.signal.failure(), None);
            assert_eq!(self.staged, Some(42));
            assert_eq!(self.expected, ExecutionError::Capacity { resource: "pool" });
            Err(self.expected)
        }

        fn discard(&mut self) {
            if self.typed && !self.stream {
                assert_eq!(self.signal.failure(), Some(self.expected));
                assert_eq!(self.staged.take(), Some(42));
                self.released = true;
            }
        }
    }
    for (effect, failed, expected, typed, stream) in [
        (
            OutputOutcome::Direct(DirectOutcome::Committed),
            false,
            ExecutionError::Invocation,
            false,
            false,
        ),
        (
            OutputOutcome::Direct(DirectOutcome::Unchanged),
            false,
            ExecutionError::Invocation,
            false,
            false,
        ),
        (
            OutputOutcome::Direct(DirectOutcome::Committed),
            true,
            ExecutionError::Invocation,
            false,
            false,
        ),
        (
            OutputOutcome::Direct(DirectOutcome::Failed),
            false,
            ExecutionError::Effect,
            false,
            false,
        ),
        (
            OutputOutcome::Direct(DirectOutcome::Unknown),
            false,
            ExecutionError::Effect,
            false,
            false,
        ),
        (
            OutputOutcome::NotReported,
            false,
            ExecutionError::Platform,
            false,
            false,
        ),
        (
            OutputOutcome::NotReported,
            false,
            ExecutionError::Platform,
            true,
            false,
        ),
        (
            OutputOutcome::NotReported,
            false,
            ExecutionError::Invocation,
            true,
            false,
        ),
        (
            OutputOutcome::NotReported,
            false,
            ExecutionError::Invocation,
            true,
            true,
        ),
        (
            OutputOutcome::NotReported,
            false,
            ExecutionError::Capacity { resource: "pool" },
            true,
            false,
        ),
        (
            OutputOutcome::NotReported,
            false,
            ExecutionError::Capacity { resource: "pool" },
            true,
            true,
        ),
    ] {
        let image = scheduling_local();
        let mut gate = DeterministicGate::<8, 8>::new(image.reborrow(), profile().epoch).unwrap();
        let storage = InlineSchedulerStorage::<8, 8>::new(&image).unwrap();
        let mut machine = Machine::new(
            Prepared::new(image, profile(), &Bindings, false).unwrap(),
            storage,
            NoDeferred,
        )
        .unwrap();
        let signal = DeterministicSignal::default();
        let mut driver = Driver::new(NoClock);
        let mut body = ReportingBody {
            signal: &signal,
            outcome: CallbackOutcome { effect, failed },
            expected,
            commands: [None],
            pool: PayloadPool::new(
                profile().epoch,
                inline_table(1, |_| Slot::default()).unwrap(),
            )
            .unwrap(),
            released: false,
            invoked: false,
            typed,
            staged: None,
            stream,
        };
        let mut terminal = None;
        for _ in 0..1000 {
            let first = !body.invoked;
            let step = driver.step(&mut machine, &mut gate, &signal, &mut body);
            if first && body.invoked {
                assert!(matches!(step, Err(error) if error == expected));
                assert!(body.released);
                assert!(body.commands[0].is_none());
            }
            if let Ok(DriverStep::Terminal(result)) = step {
                terminal = Some(result);
                break;
            }
        }
        assert_eq!(terminal, Some(Terminal::Failed(expected)));
        let owner = machine.image().enclave().reactions()[ReactionIndex::new(0)].reactor();
        assert_eq!(
            machine.direct_effects(owner).unwrap().commitments,
            u64::from(effect == OutputOutcome::Direct(DirectOutcome::Committed))
        );
        assert!(body.released);
        assert!(body.commands[0].is_none());
    }
}

/// Physical waits retain every batch ticket through release or abort.
#[test]
fn batch_physical_wait_retains_all_tickets_until_release_or_abort() {
    struct Fixed(ClockSample);
    impl Clock for Fixed {
        fn sample(&mut self) -> Result<ClockSample, ExecutionError> {
            Ok(self.0)
        }
    }
    for abort in [false, true] {
        let image = batch();
        let options = crate::execution::setup::ExecutionProfile {
            physical_mapping: true,
            pacing: crate::execution::setup::Pacing::Native,
            ..profile()
        };
        let mut gate = DeterministicGate::<8, 8>::new(image.reborrow(), options.epoch).unwrap();
        let storage = InlineSchedulerStorage::<8, 8, 2>::new(&image).unwrap();
        let mut machine = Machine::new(
            Prepared::new(image, options, &Bindings, false).unwrap(),
            storage,
            NoDeferred,
        )
        .unwrap();
        let signal = DeterministicSignal::default();
        // Excess journal backing verifies that import uses the compiled prefix.
        let mut driver = BatchDriver::<_, (), 2, 8>::new(
            Fixed(ClockSample {
                epoch: options.epoch,
                elapsed: Duration::ZERO,
            }),
            2,
        )
        .unwrap();
        let mut trace = Trace::default();
        let held = (0..2048).any(|_| {
            matches!(
                driver
                    .step(&mut machine, &mut gate, &signal, &mut trace)
                    .unwrap(),
                DriverStep::Pending {
                    wait: WaitSet {
                        physical_release: Some(_),
                        ..
                    },
                    ..
                }
            )
        });
        assert!(held);
        assert_eq!(machine.active_invocations(), 2);
        assert!(trace.entries.is_empty());
        if abort {
            machine.request_stop(StopRequest::Abort).unwrap();
        } else {
            driver.clock_mut().0.elapsed = Duration::from_millis(50);
        }
        let mut terminated = false;
        for _ in 0..2048 {
            let step = driver
                .step(&mut machine, &mut gate, &signal, &mut trace)
                .unwrap();
            if let DriverStep::Terminal(terminal) = step {
                assert!(abort);
                assert_eq!(terminal, Terminal::Aborted);
                terminated = true;
                break;
            }
            if !abort && trace.entries.len() == 2 && machine.active_invocations() == 0 {
                break;
            }
        }
        assert_eq!(machine.active_invocations(), 0);
        assert_eq!(terminated, abort);
        assert_eq!(trace.entries.len(), if abort { 0 } else { 2 });
    }
}

/// A runnable peer journal enters graceful shutdown before an unrelated device acknowledgment.
/// The driver retries that journal when the preceding journal retires.
#[cfg(feature = "deferred-effects")]
#[test]
fn batch_imports_peer_journal_before_deferred_acknowledgment() {
    use crate::{
        sched::effects::{BoundedDeferred, DeferredOutcome, OutputOutcome, PermitIndex, Permits},
        storage::OperationId,
    };
    use boomerang_runtime_types::image::{
        ActionIndex, EnclaveImage, EnclaveImageView, LocalCapacityImage, LocalScheduleImage,
        LocalScheduleView, ReactionPolicyImage, ReactorIndex, ScopeIndex,
    };
    use tinymap::TinyMapRef;

    /// Releases the fixture's timer callbacks without a physical wait.
    struct Fixed(#[doc = "The fixture's unchanged clock sample."] ClockSample);
    impl Clock for Fixed {
        fn sample(&mut self) -> Result<ClockSample, ExecutionError> {
            Ok(self.0)
        }
    }

    /// Submits one device operation before a peer requests graceful stop.
    struct DeferredStop {
        /// Device operation that remains unresolved until the test acknowledges it.
        operation: Option<OperationId>,
        /// Callback order observed through the production batch driver.
        callbacks: std::vec::Vec<u32>,
        /// The second callback's stop command remains driver-owned until import.
        commands: [Option<Command>; 1],
    }
    impl super::Bindings<Permits<1>> for DeferredStop {
        fn invoke<S: SchedulerStorage, E: EffectPolicy<Permits = Permits<1>>>(
            &mut self,
            selected: ReactionIndex,
            access: crate::execution::driver::CallbackAccess<'_, Permits<1>>,
            _: &Machine<'_, S, E>,
        ) -> CallbackOutcome {
            self.callbacks.push(selected.as_u32());
            match selected.as_u32() {
                0 => {
                    assert!(self.operation.is_none());
                    self.operation = Some(access.permits.submit(PermitIndex::new(0)).unwrap());
                }
                1 => {
                    self.commands[0] = Some(Command::Stop(StopRequest::Graceful {
                        delay: Duration::ZERO,
                    }));
                    return CallbackOutcome::unit();
                }
                _ => panic!("unexpected callback"),
            }
            CallbackOutcome {
                effect: OutputOutcome::Pending,
                failed: false,
            }
        }

        fn commands(&mut self) -> &mut [Option<Command>] {
            &mut self.commands
        }

        fn release(&mut self, _: PayloadHandle) {
            panic!("unexpected payload");
        }

        fn release_driver(&mut self) -> DriverRelease {
            DriverRelease::Complete
        }
    }

    let base = batch();
    let reactions = [
        base.enclave().reactions()[ReactionIndex::new(0)]
            .clone()
            .with_external_effect(true),
        base.enclave().reactions()[ReactionIndex::new(1)].clone(),
    ];
    let descendants = [ScopeIndex::new(0), ScopeIndex::new(1)];
    let enclave = EnclaveImageView::new(EnclaveImage {
        reactors: base.enclave().reactors(),
        scopes: base.enclave().scopes(),
        actions: base.enclave().actions(),
        reactions: TinyMapRef::from_slice(&reactions),
        reaction_triggers: base.enclave().action_triggers(ActionIndex::new(0)),
        scope_descendants: &descendants,
        storage_bounds: base.enclave().storage_bounds(),
        ..IMAGE.clone()
    })
    .unwrap();
    let policies = [
        ReactionPolicyImage {
            deferred_operations: 1,
            ..POLICY
        },
        POLICY,
    ];
    let image = LocalScheduleView::new(
        enclave,
        LocalScheduleImage {
            reactions: TinyMapRef::from_slice(&policies),
            capacities: LocalCapacityImage {
                deferred_operations: 1,
                acknowledgments: 1,
                // Retirement and its proof fit in one turn, which exercises the import retry.
                work_per_turn: 64,
                ..base.local().capacities
            },
            ..*base.local()
        },
    )
    .unwrap();
    let options = crate::execution::setup::ExecutionProfile {
        physical_mapping: true,
        ..profile()
    };
    let mut gate = DeterministicGate::<8, 8>::new(image.reborrow(), options.epoch).unwrap();
    let storage = InlineSchedulerStorage::<8, 8, 2>::new(&image).unwrap();
    let effects = BoundedDeferred::<1, 1, 2>::new(image.local().capacities, options.epoch).unwrap();
    let mut machine = Machine::new(
        Prepared::new(image, options, &Bindings, true).unwrap(),
        storage,
        effects,
    )
    .unwrap();
    let signal = DeterministicSignal::default();
    let mut driver = BatchDriver::<_, Permits<1>, 2, 4>::new(
        Fixed(ClockSample {
            epoch: options.epoch,
            elapsed: Duration::from_millis(50),
        }),
        2,
    )
    .unwrap();
    let mut bindings = DeferredStop {
        operation: None,
        callbacks: std::vec::Vec::new(),
        commands: [None],
    };

    let wait = (0..2048)
        .find_map(|_| {
            match driver
                .step(&mut machine, &mut gate, &signal, &mut bindings)
                .unwrap()
            {
                DriverStep::Continue => None,
                DriverStep::Pending { wait, .. } => Some(wait),
                DriverStep::Terminal(_) => panic!("shutdown lost the unresolved device operation"),
            }
        })
        .expect("shutdown must expose the device acknowledgment wait");
    assert_eq!(bindings.callbacks, [0, 1]);
    assert_eq!(
        machine.active_invocations(),
        0,
        "the peer journal must retire before the device acknowledgment"
    );
    assert_eq!(machine.lifecycle(), LifecycleState::Draining);
    assert!(wait.effects && wait.lifecycle);
    assert!(!wait.active_invocation);
    assert!(machine.effect_policy().any_pending());
    assert_eq!(
        machine
            .direct_effects(ReactorIndex::new(0))
            .unwrap()
            .commitments,
        0
    );

    machine
        .acknowledge(bindings.operation.unwrap(), DeferredOutcome::Committed)
        .unwrap();
    let terminal = (0..2048)
        .find_map(|_| {
            match driver
                .step(&mut machine, &mut gate, &signal, &mut bindings)
                .unwrap()
            {
                DriverStep::Terminal(terminal) => Some(terminal),
                DriverStep::Continue => None,
                DriverStep::Pending { wait, .. } => {
                    panic!("acknowledged shutdown retained a wait: {wait:?}")
                }
            }
        })
        .expect("the device acknowledgment must release graceful shutdown");
    assert_eq!(terminal, Terminal::Graceful);
    assert_eq!(machine.executed_invocations(), 2);
    assert!(!machine.effect_policy().any_pending());
    assert_eq!(
        machine
            .direct_effects(ReactorIndex::new(0))
            .unwrap()
            .commitments,
        1
    );
}

#[test]
fn accepted_typed_values_publish_on_failure_and_discard_on_abort() {
    use crate::{
        execution::context::{StagedCommand, Staging},
        sched::machine::Terminal,
        storage::{inline_table, InlineTable, PayloadPool, PayloadSlot, Slot},
    };
    use boomerang_runtime_types::image::*;
    use tinymap::{SliceRange, TinyMapRef};

    const BINDINGS: [RequiredBindingImage<'static>; 3] = [
        REQUIRED_BINDINGS[0],
        REQUIRED_BINDINGS[1],
        RequiredBindingImage::new(BindingSlotId::new("cport"), BindingKind::Port),
    ];
    struct Registry;
    impl crate::execution::setup::BindingRegistry for Registry {
        fn kind(&self, slot: BindingSlotIndex) -> Option<BindingKind> {
            BINDINGS
                .get(slot.as_u32() as usize)
                .map(|binding| binding.kind())
        }
    }
    let reactions = [ReactionImage::new(
        ReactorIndex::new(0),
        ScopeIndex::new(0),
        0,
        BindingSlotIndex::new(1),
        SliceRange::new(0, 0),
        SliceRange::new(0, 1),
        SliceRange::new(0, 1),
        SliceRange::new(0, 0),
    )];
    let ports = [PortImage::new(
        ScopeIndex::new(0),
        SliceRange::new(0, 0),
        BindingSlotIndex::new(2),
    )];
    let port_refs = [PortIndex::new(0)];
    let action_refs = [ActionIndex::new(0)];
    let image = LocalScheduleView::new(
        EnclaveImageView::new(EnclaveImage {
            reactions: TinyMapRef::from_slice(&reactions),
            ports: TinyMapRef::from_slice(&ports),
            reaction_effect_ports: &port_refs,
            reaction_actions: &action_refs,
            required_bindings: TinyMapRef::from_slice(&BINDINGS),
            ..IMAGE.clone()
        })
        .unwrap(),
        LOCAL,
    )
    .unwrap();

    struct Retained {
        single_port: bool,
        result: Staging<u8, 2>,
        pool: PayloadPool<u8, InlineTable<PayloadSlot, Slot<u8>, 2>>,
        callbacks: usize,
        published: std::vec::Vec<u8>,
        captured: std::vec::Vec<u8>,
        discarded: std::vec::Vec<u8>,
        released: std::vec::Vec<u8>,
    }

    impl super::Bindings<()> for Retained {
        const CAPTURE: bool = true;
        fn accepted<S: SchedulerStorage, E: EffectPolicy<Permits = ()>>(
            &mut self,
            event: Accepted,
            machine: &Machine<'_, S, E>,
        ) -> Result<(), ExecutionError> {
            if let Accepted::Port(port, tag) = event {
                assert_eq!(tag, Tag::new(Duration::from_millis(50), 0));
                self.captured
                    .push(*self.pool.get(machine.port_value(port).unwrap())?);
            }
            Ok(())
        }

        fn invoke<S: SchedulerStorage, E: EffectPolicy<Permits = ()>>(
            &mut self,
            _: ReactionIndex,
            _: crate::execution::driver::CallbackAccess<'_, ()>,
            _: &Machine<'_, S, E>,
        ) -> CallbackOutcome {
            unreachable!("the application uses an owned invocation")
        }

        fn stage_result<S: SchedulerStorage, E: EffectPolicy<Permits = ()>>(
            &mut self,
            _: ReactionIndex,
            _: super::CallbackAccess<'_, ()>,
            _: &Machine<'_, S, E>,
            _: impl FnMut(ExecutionError),
        ) -> CallbackOutcome {
            self.callbacks += 1;
            if self.single_port {
                assert!(self
                    .result
                    .push(
                        StagedCommand::Port {
                            port: PortIndex::new(0),
                            value: 3
                        },
                        None
                    )
                    .is_ok());
                return CallbackOutcome::unit();
            }
            for value in [1, 2] {
                assert!(self
                    .result
                    .push(
                        StagedCommand::Schedule {
                            action: ActionIndex::new(0),
                            delay: Duration::from_nanos(1),
                            value,
                        },
                        None
                    )
                    .is_ok());
            }
            CallbackOutcome::unit()
        }

        fn retain_single_port<R>(
            &self,
            validate: impl FnOnce(PortIndex) -> Result<R, ExecutionError>,
        ) -> Result<Option<R>, ExecutionError> {
            self.result.single_port().map(validate).transpose()
        }

        fn retain_typed_result(&self) -> Result<bool, ExecutionError> {
            assert!(self.pool.has_capacity(self.result.payload_count()));
            Ok(true)
        }

        fn take_typed_command(
            &mut self,
            remaining: usize,
            _: impl FnMut(ExecutionError),
        ) -> Result<Command, ExecutionError> {
            let staged = self.result.take_planned(remaining).unwrap();
            let (value, command) = match staged {
                StagedCommand::Schedule {
                    action,
                    delay,
                    value,
                } => (
                    value,
                    Command::Schedule {
                        action,
                        delay,
                        payload: Some(self.pool.insert(value).unwrap()),
                    },
                ),
                StagedCommand::Port { port, value } => (
                    value,
                    Command::SetPort {
                        port,
                        payload: self.pool.insert(value).unwrap(),
                    },
                ),
                _ => unreachable!(),
            };
            self.published.push(value);
            Ok(command)
        }

        fn commands(&mut self) -> &mut [Option<Command>] {
            &mut []
        }

        fn release(&mut self, payload: PayloadHandle) {
            self.released.push(self.pool.take(payload).unwrap());
        }

        fn release_driver(&mut self) -> DriverRelease {
            DriverRelease::Complete
        }
        fn result(&mut self) -> impl CallbackResult + '_ {
            self
        }
    }
    impl CallbackResult for &mut Retained {
        fn discard_command(&mut self, remaining: usize) -> Result<(), ExecutionError> {
            let value = match self.result.take_planned(remaining).unwrap() {
                StagedCommand::Schedule { value, .. } | StagedCommand::Port { value, .. } => value,
                _ => unreachable!(),
            };
            assert_eq!(self.released, self.published);
            self.discarded.push(value);
            Ok(())
        }

        fn preflight(
            &mut self,
            validate: impl FnOnce(
                &mut dyn ExactSizeIterator<Item = CommandEffect>,
            ) -> Result<(), ExecutionError>,
        ) -> Result<(), ExecutionError> {
            validate(&mut self.result.effects())
        }

        fn prepare_into(
            &mut self,
            _: impl FnMut(Command) -> Result<(), Command>,
            _: impl FnMut(ExecutionError),
        ) -> Result<bool, ExecutionError> {
            panic!("the accepted result must stay typed until publication")
        }
    }

    // Direct port storage cannot keep the previous value alive across tags.
    let edges = [(PortIndex::new(0), PortIndex::new(0), 1)];
    let delayed = image.reborrow().with_delays(&edges).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(&delayed).unwrap();
    let mut machine = Machine::new(
        Prepared::new(delayed, profile(), &Registry, false).unwrap(),
        storage,
        NoDeferred,
    )
    .unwrap();
    machine.configure_binding_storage(Some(true));
    assert!(!machine.direct_port_inputs);

    for (single_port, abort, publish_first) in [
        (false, false, false),
        (false, true, true),
        (true, false, false),
        (true, true, false),
        (true, false, true),
    ] {
        let mut gate = DeterministicGate::<8, 8>::new(image.reborrow(), profile().epoch).unwrap();
        let storage = InlineSchedulerStorage::<8, 8>::new(&image).unwrap();
        let mut machine = Machine::new(
            Prepared::new(image.reborrow(), profile(), &Registry, false).unwrap(),
            storage,
            NoDeferred,
        )
        .unwrap();
        machine.configure_binding_storage(None);
        let signal = DeterministicSignal::default();
        let mut driver = Driver::new(NoClock);
        let mut bindings = Retained {
            single_port,
            result: Default::default(),
            pool: PayloadPool::new(
                profile().epoch,
                inline_table(2, |_| Slot::default()).unwrap(),
            )
            .unwrap(),
            callbacks: 0,
            published: Default::default(),
            captured: Default::default(),
            discarded: Default::default(),
            released: Default::default(),
        };
        for _ in 0..128 {
            assert!(matches!(
                driver
                    .step(&mut machine, &mut gate, &signal, &mut bindings)
                    .unwrap(),
                DriverStep::Continue
            ));
            if bindings.callbacks != 0 {
                break;
            }
        }
        assert_eq!(bindings.callbacks, 1);
        assert!(bindings.published.is_empty());
        assert!(bindings.pool.has_capacity(2));

        if publish_first {
            for _ in 0..16 {
                assert!(matches!(
                    driver
                        .step(&mut machine, &mut gate, &signal, &mut bindings)
                        .unwrap(),
                    DriverStep::Continue
                ));
                if !bindings.published.is_empty() {
                    break;
                }
            }
            assert_eq!(bindings.published, [if single_port { 3 } else { 1 }]);
        }
        if abort {
            machine.request_stop(StopRequest::Abort).unwrap();
        } else {
            signal.latch(ExecutionError::Platform);
        }

        let mut terminal = None;
        for _ in 0..128 {
            let published = bindings.published.len();
            let discarded = bindings.discarded.len();
            if let DriverStep::Terminal(result) = driver
                .step(&mut machine, &mut gate, &signal, &mut bindings)
                .unwrap()
            {
                terminal = Some(result);
                break;
            }
            assert!(
                bindings.published.len() + bindings.discarded.len() <= published + discarded + 1
            );
        }
        let (expected, published, discarded): (_, &[u8], &[u8]) = match (single_port, abort) {
            (false, false) => (Terminal::Failed(ExecutionError::Platform), &[1, 2], &[]),
            (false, true) => (Terminal::Aborted, &[1], &[2]),
            (true, false) => (Terminal::Failed(ExecutionError::Platform), &[3], &[]),
            (true, true) => (Terminal::Aborted, &[], &[3]),
        };
        assert_eq!(terminal, Some(expected));
        assert_eq!(bindings.discarded, discarded);
        assert_eq!(bindings.published, published);
        assert_eq!(bindings.released, published);
        assert_eq!(bindings.captured, if single_port { published } else { &[] });
        assert_eq!(bindings.callbacks, 1);
        assert_eq!(bindings.result.payload_count(), 0);
        assert!(bindings.pool.has_capacity(2));
    }
}

/// A modal callback returns before the driver inspects the queued events.
#[test]
fn modal_preview_respects_the_driver_quota() {
    for batch in [false, true] {
        let slow = modal_reset_trace(1, batch, false);
        let fast = modal_reset_trace(512, batch, false);
        assert_eq!(slow, fast);
        assert_eq!(
            slow.0,
            [5, 10, 12].map(|time| Tag::new(Duration::from_nanos(time), 0))
        );
        assert_eq!(slow.1, (0..40).collect::<std::vec::Vec<_>>());
    }
}

/// Abort closes admission on the next turn even when preview work remains.
#[test]
fn abort_preempts_suspended_modal_preview() {
    for batch in [false, true] {
        let (tags, released) = modal_reset_trace(1, batch, true);
        assert_eq!(tags, [Tag::new(Duration::from_nanos(5), 0)]);
        assert_eq!(released, (0..40).collect::<std::vec::Vec<_>>());
    }
}

fn modal_reset_trace(
    quota: u32,
    batch: bool,
    abort: bool,
) -> (std::vec::Vec<Tag>, std::vec::Vec<usize>) {
    use crate::{
        sched::{
            admission::AdmissionExt,
            work::{Event, EventTarget},
        },
        storage::{
            inline_table, scheduler::EventQueue, InlineTable, PayloadPool, PayloadSlot, Slot,
        },
        test_support::modal_images,
    };
    use boomerang_runtime_types::image::{ActionIndex, EnclaveImageView, LocalScheduleView};

    const QUEUED: usize = 40;
    struct ResetBinding {
        tags: std::vec::Vec<Tag>,
        released: std::vec::Vec<usize>,
        values: PayloadPool<
            std::boxed::Box<usize>,
            InlineTable<PayloadSlot, Slot<std::boxed::Box<usize>>, QUEUED>,
        >,
        commands: [Option<Command>; 2],
    }
    impl super::Bindings<()> for ResetBinding {
        fn invoke<S: SchedulerStorage, E: EffectPolicy<Permits = ()>>(
            &mut self,
            reaction: ReactionIndex,
            access: CallbackAccess<'_, ()>,
            machine: &Machine<'_, S, E>,
        ) -> CallbackOutcome {
            self.tags.push(access.tag());
            if self.tags.len() == 1 {
                let effect = machine.image().enclave().reactions()[reaction]
                    .mode_effect()
                    .unwrap();
                self.commands = [Some(Command::Mode(effect)), Some(Command::Mode(effect))];
            }
            CallbackOutcome::unit()
        }

        fn commands(&mut self) -> &mut [Option<Command>] {
            &mut self.commands
        }

        fn release(&mut self, payload: PayloadHandle) {
            self.released.push(*self.values.take(payload).unwrap());
        }

        fn release_driver(&mut self) -> DriverRelease {
            DriverRelease::Complete
        }
    }

    let mut local = LOCAL;
    local.capacities.events = 64;
    local.capacities.work_per_turn = quota;
    let view = LocalScheduleView::new(
        EnclaveImageView::new(modal_images::periodic()).unwrap(),
        local,
    )
    .unwrap();
    let prepared = Prepared::new(view, profile(), &Bindings, false).unwrap();
    let storage = InlineSchedulerStorage::<8, 64>::new(prepared.image()).unwrap();
    let mut gate =
        DeterministicGate::<8, 8>::new(prepared.image().reborrow(), profile().epoch).unwrap();
    let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
    let signal = DeterministicSignal::default();
    let mut binding = ResetBinding {
        tags: std::vec::Vec::new(),
        released: std::vec::Vec::new(),
        values: PayloadPool::new(
            profile().epoch,
            inline_table(QUEUED, |_| Slot::default()).unwrap(),
        )
        .unwrap(),
        commands: [None, None],
    };
    // Seed future events in the affected scope. The first timer callback resets that scope.
    for number in 0..QUEUED {
        machine
            .storage
            .parts()
            .events
            .push(Event {
                tag: Tag::new(Duration::from_nanos(100 + number as u64), 0),
                sequence: 100 + number as u64,
                target: EventTarget::Action(ActionIndex::new(0)),
                modal_revision: 0,
                payload: Some(binding.values.insert(std::boxed::Box::new(number)).unwrap()),
                suspended: None,
            })
            .unwrap();
    }
    let mut driver = Driver::new(NoClock);
    let mut batch_driver = BatchDriver::<_, _, 1, 4>::new(NoClock, 1).unwrap();
    let mut after_return = 0;
    for _ in 0..4000 {
        let result = if batch {
            batch_driver.step(&mut machine, &mut gate, &signal, &mut binding)
        } else {
            driver.step(&mut machine, &mut gate, &signal, &mut binding)
        };
        let result = result.unwrap();
        if abort && matches!(result, DriverStep::Terminal(Terminal::Aborted)) {
            return (binding.tags, {
                binding.released.sort_unstable();
                binding.released
            });
        }
        assert!(matches!(result, DriverStep::Continue));
        if abort && after_return == 4 {
            assert_eq!(
                gate.reserve(ActionIndex::new(0)),
                Err(crate::error::AdmissionError::Closed),
            );
        }
        if machine.executed_invocations() != 0 {
            after_return += 1;
        }
        if abort && after_return == 4 {
            machine.request_stop(StopRequest::Abort).unwrap();
        }
        if quota == 1
            && after_return != 0
            && after_return <= QUEUED
            && (!abort || after_return <= 4)
        {
            assert!(binding.released.is_empty());
            assert_eq!(machine.active_invocations(), 1);
            if !batch {
                assert!(binding.commands.iter().all(Option::is_some));
            }
        }
        if binding.tags.len() == 3 {
            break;
        }
    }
    assert!(!abort, "abort did not reach terminal state");
    binding.released.sort_unstable();
    (binding.tags, binding.released)
}
