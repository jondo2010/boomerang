//! Existing regressions for boundary revision invalidation and retained waits.
use super::*;
use crate::{
    execution::invocation::ActualInvocation,
    sched::{admission::DeterministicGate, effects::NoDeferred},
    storage::scheduler::InlineSchedulerStorage,
    storage::{inline_table, PayloadPool, PayloadSlot, Slot},
    test_support::images::*,
};

/// A producer can publish after progress proof but before route-scan wait registration.
#[test]
fn arrival_after_progress_proof_prevents_an_obsolete_route_wait() {
    use crate::sched::admission::{AdmissionExt, NativeInput};
    use crate::time::ClockSample;

    let options = crate::execution::setup::ExecutionProfile {
        physical_mapping: true,
        ..profile()
    };
    let prepared = Prepared::new(native(), options, &NativeBindings, false).unwrap();
    let mut gate =
        DeterministicGate::<8, 8>::new(prepared.image().reborrow(), options.epoch).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(prepared.image()).unwrap();
    let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
    let sample = ClockSample {
        epoch: options.epoch,
        elapsed: Duration::from_nanos(7),
    };
    machine.observe_clock(sample).unwrap();
    for _ in 0..1000 {
        machine.advance(&mut gate).unwrap();
        if matches!(machine.boundary.continuation, Continuation::Announce(..)) {
            break;
        }
    }
    assert!(matches!(
        machine.boundary.continuation,
        Continuation::Announce(..)
    ));
    let mut pool = PayloadPool::new(
        options.epoch,
        inline_table::<PayloadSlot, _, 1>(1, |_| Slot::default()).unwrap(),
    )
    .unwrap();
    let reservation = gate.reserve(ActionIndex::new(0)).unwrap();
    gate.publish(
        reservation,
        NativeInput {
            action: ActionIndex::new(0),
            capture: sample,
            payload: pool.insert(17).unwrap(),
        },
    )
    .unwrap();
    for _ in 0..1000 {
        match machine.advance(&mut gate).unwrap() {
            Transition::Pending(_) => panic!("new input slept behind the obsolete route wait"),
            Transition::Dispatch(ticket) => {
                assert_eq!(ticket.tag(), Tag::new(sample.elapsed, 0));
                assert_eq!(
                    pool.get(machine.action_value(ActionIndex::new(0)).unwrap()),
                    Ok(&17)
                );
                return;
            }
            _ => {}
        }
    }
    panic!("accepted input did not dispatch");
}

/// Completion of ingress still validates the producer revision before ordinary work resumes.
#[test]
fn completed_ingress_restarts_after_revision_change() {
    let prepared = Prepared::new(local(), profile(), &Bindings, false).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(prepared.image()).unwrap();
    let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
    let mut gate =
        DeterministicGate::<2, 8>::new(machine.image().reborrow(), profile().epoch).unwrap();
    machine.boundary.continuation = Continuation::Work;
    gate.with(|state| *state.revision = 1);
    assert!(!machine
        .step_boundary(&mut gate, &mut StepOutput(None), &mut true, &mut (),)
        .unwrap());
    assert!(matches!(
        machine.boundary.continuation,
        Continuation::Ingress
    ));
    assert_eq!(machine.boundary.revision(), 0);
    assert!(!machine
        .step_boundary(&mut gate, &mut StepOutput(None), &mut true, &mut (),)
        .unwrap());
    assert_eq!(machine.boundary.revision(), 1);
    assert!(matches!(machine.boundary.continuation, Continuation::Work));

    for interruption in 0..3 {
        let prepared = Prepared::new(local(), profile(), &Bindings, false).unwrap();
        let storage = InlineSchedulerStorage::<8, 8>::new(prepared.image()).unwrap();
        let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
        let mut gate =
            DeterministicGate::<2, 8>::new(machine.image().reborrow(), profile().epoch).unwrap();
        let ticket = (0..256)
            .find_map(|_| match machine.advance(&mut gate).unwrap() {
                Transition::Dispatch(ticket) => Some(ticket),
                _ => None,
            })
            .expect("timer did not dispatch within its bounded startup");
        assert!(matches!(machine.boundary.continuation, Continuation::Work));
        match interruption {
            1 => {
                assert!(matches!(
                    machine.advance(&mut gate).unwrap(),
                    Transition::Continue
                ));
                assert!(matches!(
                    machine.boundary.continuation,
                    Continuation::Proof(..)
                ));
            }
            2 => {
                gate.with(|state| *state.revision += 1);
                assert!(!machine
                    .step_boundary(&mut gate, &mut StepOutput(None), &mut true, &mut (),)
                    .unwrap());
                assert!(matches!(
                    machine.boundary.continuation,
                    Continuation::Ingress
                ));
            }
            _ => {}
        }
        machine
            .complete(
                ticket,
                InvocationReport {
                    actual: ActualInvocation::Body,
                    effect: OutputOutcome::NotReported,
                    commands: &mut [],
                },
            )
            .unwrap();
        if interruption == 0 {
            assert!(matches!(machine.boundary.continuation, Continuation::Work));
            gate.with(|state| *state.revision += 1);
            assert!(!machine
                .step_boundary(&mut gate, &mut StepOutput(None), &mut true, &mut (),)
                .unwrap());
        }
        assert!(matches!(
            machine.boundary.continuation,
            Continuation::Ingress
        ));
    }
}

#[test]
fn verification_checks_silence_and_dispatch_before_crossing_full_tag_limits() {
    use crate::execution::failure::DeterministicSignal;
    use core::ops::{Bound, ControlFlow};
    struct Probe {
        limit: Bound<Tag>,
        stop: Option<Verification>,
        complete: std::vec::Vec<Tag>,
        cutoff: bool,
    }
    impl RetainedResults<()> for Probe {
        const VERIFY: bool = true;
        const CAPTURE: bool = true;
        fn verification_limit(&self) -> Bound<Tag> {
            self.limit
        }
        fn verify(&mut self, at: Verification) -> Result<ControlFlow<()>, ExecutionError> {
            match at {
                Verification::Complete(tag) => self.complete.push(tag),
                Verification::Limit => self.cutoff = true,
                _ => {}
            }
            Ok(if self.stop == Some(at) {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            })
        }
    }
    let first = Tag::new(Duration::from_millis(50), 0);
    let later = Tag::new(first.offset(), 2);
    let tail = Tag::new(Duration::from_millis(80), 0);
    let provider = Verification::BeforeDispatch(ReactionIndex::new(0), later);
    for (limit, stop, expected, cutoff, timeout) in [
        (
            Bound::Included(tail),
            Some(Verification::BeforeAdvance(later)),
            &[first][..],
            false,
            false,
        ),
        (
            Bound::Included(tail),
            Some(provider),
            &[first],
            false,
            false,
        ),
        (
            Bound::Included(tail),
            Some(Verification::Accepted),
            &[first],
            false,
            false,
        ),
        (Bound::Included(later), None, &[first, later], true, false),
        (Bound::Excluded(later), None, &[first], true, false),
        (Bound::Included(tail), None, &[first, later], true, false),
        (Bound::Included(tail), None, &[first], false, true),
    ] {
        let prepared = Prepared::new(local(), profile(), &Bindings, false).unwrap();
        let storage = InlineSchedulerStorage::<8, 8>::new(prepared.image()).unwrap();
        let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
        if timeout {
            machine.set_application_timeout(first.offset()).unwrap();
        }
        machine.enqueue(ActionIndex::new(0), later, None).unwrap();
        let mut gate =
            DeterministicGate::<2, 8>::new(machine.image().reborrow(), profile().epoch).unwrap();
        let mut probe = Probe {
            limit,
            stop,
            complete: std::vec![],
            cutoff: false,
        };
        let mut dispatched = std::vec::Vec::new();
        let mut terminal = None;
        let signal = DeterministicSignal::default();
        for _ in 0..1000 {
            let mut output = StepOutput::new();
            machine
                .advance_handoff_with_signal(&mut gate, &signal, &mut output, &mut probe)
                .unwrap();
            match machine.checked_transition(output.take()) {
                Transition::Dispatch(ticket) => {
                    dispatched.push(ticket.tag());
                    let mut request = [Some(Command::Stop(StopRequest::Graceful {
                        delay: Duration::ZERO,
                    }))];
                    machine
                        .complete(
                            ticket,
                            InvocationReport {
                                actual: ActualInvocation::Body,
                                effect: OutputOutcome::NotReported,
                                commands: if stop == Some(Verification::Accepted) {
                                    &mut request
                                } else {
                                    &mut []
                                },
                            },
                        )
                        .unwrap();
                }
                Transition::Terminal(result) => {
                    terminal = Some(result);
                    break;
                }
                _ => {}
            }
        }
        assert_eq!(dispatched, expected, "{limit:?} {stop:?}");
        if stop == Some(Verification::Accepted) {
            assert!(probe.complete.is_empty());
        } else {
            assert_eq!(probe.complete, expected);
        }
        assert_eq!(probe.cutoff, cutoff);
        assert_eq!(
            terminal,
            Some(if timeout {
                Terminal::Graceful
            } else {
                Terminal::Aborted
            })
        );
        assert_eq!(machine.active_invocations(), 0);
    }
}
