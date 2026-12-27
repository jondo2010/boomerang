//! Scoped finality tests with deterministic admission and report interleavings.
//!
//! The cases verify that reservations constrain only compiled dependants and that passive queries do not alter native assignment.
//! Publication during ingress or proof must restart accounting before the machine returns an idle wait.
use super::*;
use crate::execution::invocation::{ActualInvocation, InvocationReport};
use crate::sched::effects::{NoDeferred, OutputOutcome};
use crate::storage::scheduler::InlineSchedulerStorage;
use crate::{
    execution::setup::Prepared,
    sched::{admission::*, machine::*},
    storage::*,
    test_support::images::*,
    time::*,
};
/// Drives the test machine until it returns an explicit pending wait.
fn pending(
    machine: &mut Machine<'_, InlineSchedulerStorage<8, 8>, NoDeferred>,
    gate: &mut DeterministicGate<'_, 8, 8>,
) {
    for _ in 0..2000 {
        if matches!(machine.advance(gate).unwrap(), Transition::Pending(_)) {
            return;
        }
    }
    panic!("no pending transition");
}
/// Verifies that reservations constrain only compiled dependants.
#[test]
fn reservations_constrain_only_compiled_dependants() {
    let prepared = Prepared::new(two_native(), profile(), &NativeBindings, false).unwrap();
    let mut gate =
        DeterministicGate::<8, 8>::new(prepared.image().reborrow(), profile().epoch).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(prepared.image()).unwrap();
    let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
    let reservation = gate.reserve(ActionIndex::new(0)).unwrap();
    machine
        .observe_clock(ClockSample {
            epoch: profile().epoch,
            elapsed: Duration::from_nanos(8),
        })
        .unwrap();
    pending(&mut machine, &mut gate);
    let bound = ProgressBound::ThroughTime(Duration::from_nanos(7));
    assert_eq!(
        machine.completion(CompletionScope::Reactor(ReactorIndex::new(0)), bound),
        Completion::Pending
    );
    assert_eq!(
        machine.completion(CompletionScope::Reactor(ReactorIndex::new(1)), bound),
        Completion::Complete
    );
    gate.cancel(reservation).unwrap();
    pending(&mut machine, &mut gate);
    assert_eq!(
        machine.completion(CompletionScope::Enclave, bound),
        Completion::Complete
    );
    assert_eq!(machine.executed_invocations(), 0);
    assert_eq!(machine.last_executed_tag(), None);
}
/// Verifies that passive queries preserve native assignment after finality.
#[test]
fn passive_queries_preserve_native_assignment_after_finality() {
    let prepared = Prepared::new(native(), profile(), &NativeBindings, false).unwrap();
    let mut gate =
        DeterministicGate::<8, 8>::new(prepared.image().reborrow(), profile().epoch).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(prepared.image()).unwrap();
    let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
    let sample = ClockSample {
        epoch: profile().epoch,
        elapsed: Duration::from_nanos(7),
    };
    machine.observe_clock(sample).unwrap();
    pending(&mut machine, &mut gate);
    let revision = gate.with(|s| *s.revision);
    let last = ProgressBound::ThroughTag(Tag::new(sample.elapsed, u64::MAX));
    for _ in 0..10 {
        assert_eq!(
            machine.completion(CompletionScope::Enclave, last),
            Completion::Pending
        );
    }
    assert_eq!(gate.with(|s| *s.revision), revision);
    let reservation = gate.reserve(ActionIndex::new(0)).unwrap();
    let slots = inline_table::<PayloadSlot, _, 1>(1, |_| Slot::default()).unwrap();
    let mut pool = PayloadPool::new(profile().epoch, slots).unwrap();
    gate.publish(
        reservation,
        NativeInput {
            action: ActionIndex::new(0),
            capture: sample,
            payload: pool.insert(1).unwrap(),
        },
    )
    .unwrap();
    for _ in 0..2000 {
        if let Transition::Dispatch(ticket) = machine.advance(&mut gate).unwrap() {
            assert_eq!(ticket.tag(), Tag::new(sample.elapsed, 0));
            return;
        }
    }
    panic!("no native dispatch");
}
/// Verifies that publication rejection preserves payload and reservation.
#[test]
fn publication_rejection_preserves_payload_and_reservation() {
    let mut gate = DeterministicGate::<8, 8>::new(native(), profile().epoch).unwrap();
    let reservation = gate.reserve(ActionIndex::new(0)).unwrap();
    let slots = inline_table::<PayloadSlot, _, 1>(1, |_| Slot::default()).unwrap();
    let mut pool = PayloadPool::new(profile().epoch, slots).unwrap();
    let (error, input) = gate
        .publish(
            reservation,
            NativeInput {
                action: ActionIndex::new(0),
                capture: ClockSample {
                    epoch: ExecutionEpoch(99),
                    elapsed: Duration::ZERO,
                },
                payload: pool.insert(5).unwrap(),
            },
        )
        .unwrap_err();
    assert_eq!(error, crate::error::AdmissionError::Timing);
    assert_eq!(pool.take(input.payload), Ok(5));
    gate.cancel(reservation).unwrap();
}

/// Verifies that an arriving report invalidates the active wait.
#[test]
fn an_arriving_report_invalidates_the_active_wait() {
    let prepared = Prepared::new(local(), profile(), &Bindings, false).unwrap();
    let mut gate =
        DeterministicGate::<8, 8>::new(prepared.image().reborrow(), profile().epoch).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(prepared.image()).unwrap();
    let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
    let ticket = (0..2000)
        .find_map(|_| match machine.advance(&mut gate).unwrap() {
            Transition::Dispatch(i) => Some(i),
            _ => None,
        })
        .unwrap();
    for _ in 0..12 {
        match machine.advance(&mut gate).unwrap() {
            Transition::Continue => {}
            Transition::Pending(wait) => assert!(wait.active_invocation),
            _ => panic!("issued invocation produced an unexpected transition"),
        }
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
    for _ in 0..2000 {
        if let Transition::Pending(wait) = machine.advance(&mut gate).unwrap() {
            assert!(!wait.active_invocation);
            return;
        }
    }
    panic!("no resolved wait");
}

/// Verifies that publication during proof restarts ingress before an idle wait.
#[test]
fn publication_during_proof_restarts_ingress_before_an_idle_wait() {
    let prepared = Prepared::new(native(), profile(), &NativeBindings, false).unwrap();
    let mut gate =
        DeterministicGate::<8, 8>::new(prepared.image().reborrow(), profile().epoch).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(prepared.image()).unwrap();
    let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
    pending(&mut machine, &mut gate);
    for _ in 0..12 {
        assert!(matches!(
            machine.advance(&mut gate).unwrap(),
            Transition::Continue
        ));
    }
    let reservation = gate.reserve(ActionIndex::new(0)).unwrap();
    let slots = inline_table::<PayloadSlot, _, 1>(1, |_| Slot::default()).unwrap();
    let mut pool = PayloadPool::new(profile().epoch, slots).unwrap();
    gate.publish(
        reservation,
        NativeInput {
            action: ActionIndex::new(0),
            capture: ClockSample {
                epoch: profile().epoch,
                elapsed: Duration::from_nanos(9),
            },
            payload: pool.insert(1).unwrap(),
        },
    )
    .unwrap();
    for _ in 0..2000 {
        match machine.advance(&mut gate).unwrap() {
            Transition::Dispatch(_) => return,
            Transition::Pending(_) => panic!("accepted input cannot wait for new input"),
            _ => {}
        }
    }
    panic!("no ingress dispatch");
}

/// Verifies that publication after ingress before proof does not lose a wake.
#[test]
fn publication_after_ingress_before_proof_does_not_lose_a_wake() {
    let prepared = Prepared::new(native(), profile(), &NativeBindings, false).unwrap();
    let mut gate =
        DeterministicGate::<8, 8>::new(prepared.image().reborrow(), profile().epoch).unwrap();
    let storage = InlineSchedulerStorage::<8, 8>::new(prepared.image()).unwrap();
    let mut machine = Machine::new(prepared, storage, NoDeferred).unwrap();
    pending(&mut machine, &mut gate);
    for _ in 0..3 {
        assert!(matches!(
            machine.advance(&mut gate).unwrap(),
            Transition::Continue
        ));
    }
    let reservation = gate.reserve(ActionIndex::new(0)).unwrap();
    let slots = inline_table::<PayloadSlot, _, 1>(1, |_| Slot::default()).unwrap();
    let mut pool = PayloadPool::new(profile().epoch, slots).unwrap();
    gate.publish(
        reservation,
        NativeInput {
            action: ActionIndex::new(0),
            capture: ClockSample {
                epoch: profile().epoch,
                elapsed: Duration::from_nanos(9),
            },
            payload: pool.insert(1).unwrap(),
        },
    )
    .unwrap();
    for _ in 0..2000 {
        match machine.advance(&mut gate).unwrap() {
            Transition::Dispatch(_) => return,
            Transition::Pending(_) => {
                panic!("publication must invalidate the previous ingress pass")
            }
            _ => {}
        }
    }
    panic!("no ingress dispatch");
}
