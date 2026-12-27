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
